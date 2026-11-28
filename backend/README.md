# Backend

The planner's backend, in Rust: the rewrite of the Kotlin backend it replaced (see [`docs/rust-rewrite.md`](../docs/rust-rewrite.md);
the last commit with the Kotlin backend is tagged `kotlin-backend-final`). It answers the same API on the same MongoDB data.

## Running it locally

You need [Rust](https://rustup.rs) (rustup installs the version in `rust-toolchain.toml` on its own) and MongoDB on
`localhost:27017` without a password, for example `docker run -d -p 27017:27017 mongo:8`.

```sh
cargo run
```

It listens on port 8080. Check it with:

```sh
curl http://localhost:8080/actuator/health
```

which answers `{"status":"UP"}`, or `{"status":"DOWN"}` with status 503 when MongoDB can't be reached.

To log in locally, put your osu! OAuth client in `application-local.yml` here (git ignores it, see the [root README](../README.md#run-locally))
and start with `BNPLANNER_CONFIG=application-local.yml cargo run`, as the *Backend* run configuration does.

## Settings

The keys and defaults are those the Kotlin backend had, plus `server.port` (8080) and `logging.level.root` (`info`). They are
in [`src/config.rs`](src/config.rs), and the ones about following osu! and the others are explained in the
[root README](../README.md#following-osu). As a file, the defaults are:

```yaml
mongodb:
  host: localhost
  port: 27017          # not used with a username and password, which connect through the srv record of the host
  auth-db: admin       # with a username and password, the database that user is defined in
  username: ""
  password: ""
  db: bnplanner
osu:
  client-id: ""
  client-secret: ""
  redirect-uri: ""     # empty for /login/oauth2/code/osu on the address the backend is reached on
  min-request-interval-millis: 250
  background-sync: { enabled: false, per-minute: 6 }
  follow-events: { enabled: false, every-seconds: 60, import-missing: true }
  follow-groups: { enabled: false, every-seconds: 600 }
  history-import: { per-minute: 60 }
login:
  website-url: http://localhost:3000
  secure-cookie: false # on behind https
beatmaps.keep-old: false
planner:
  wait-millis: 25000
  developers: "2369776"
cors:
  uris: http://localhost:3000,http://localhost:8080
  methods: GET,POST,PUT,OPTIONS,DELETE,PATCH
  headers: origin,content-type,accept,x-requested-with,x-csrf-token
discord:
  enabled: false
  token: ""
  public-key: ""       # needed when enabled, see Discord below
  weekly-summary: { enabled: false, cron: "0 0 9 * * MON" }
```

Each source overrides the one before:

1. the defaults,
2. `application.yml` in the working directory, or the file `BNPLANNER_CONFIG` names,
3. `/etc/bnplanner/secrets.yml`, written by the Beanstalk hook on AWS,
4. environment variables,
5. `PORT`, which Beanstalk's platform sets for nginx (5000), over `server.port` from anywhere else.

Keys are matched like Spring does, so `osu.client-id`, `osu.clientId` and `OSU_CLIENTID` are the same setting. For example, to
use another port and database:

```sh
SERVER_PORT=8081 MONGODB_DB=bnplanner-test cargo run
```

`RUST_LOG` (like `RUST_LOG=bnplanner=debug,info`) takes the place of `logging.level.root`.

On AWS, [`infra/planner.yml`](../infra/planner.yml) sets them as environment variables in upper case (`MONGODB_HOST`,
`OSU_CLIENTID`, `DISCORD_PUBLICKEY`, …), as AWS only promises names like `[A-Z_][A-Z0-9_]*` there. A setting added there or by
hand in Beanstalk must be written that way too. The passwords come from `/etc/bnplanner/secrets.yml`.

## Discord

Slash commands come in over HTTP, which needs `discord.public-key` and the Interactions Endpoint URL in Discord's developer
portal. See [`src/discord/README.md`](src/discord/README.md).

## Tests

```sh
cargo test
```

The tests need the local MongoDB. Each test gets a database of its own (`test_…`), dropped when the test ends. Set
`MONGODB_HOST` and `MONGODB_PORT` to use another MongoDB.

Before pushing, also run what CI checks:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

## Replaying contract/

[`contract/`](../contract) holds the Kotlin backend's answers to every endpoint, for each role, on a known database (see its
[README](../contract/README.md)). [`tests/contract.rs`](tests/contract.rs) replays them against this backend, and is how each
phase measures its progress: the number of recorded steps answered the same way.

```sh
cargo test --test contract -- --nocapture
```

Each run loads `contract/seed/` into a database of its own, starts a fake osu! serving `contract/osu/` and the backend itself
on random ports, logs in every role through the real osu! login, and then sends the 316 steps in order, the long-poll waiting
while the step after it is performed. It compares the status, the `Content-Type` (as a browser reads it, so
`text/plain;charset=UTF-8` is `text/plain; charset=utf-8`) and the body: JSON as JSON, ignoring key order but not array order,
a field that is `null` here and missing in the recording counts as a difference (Jackson leaves nulls out), times are compared
as times, and the placeholders (`<now>`, `<token>`, `<csrf>`, …) match any value of their kind. Other headers aren't compared
yet.

The summary is printed (with `--nocapture`) and written to `target/contract-report.md`:

- a table of passed, failed and not reachable steps per controller. *Not reachable yet* means the step couldn't even be sent:
  its role can't log in, or it needs a feed token or login state an earlier step didn't answer,
- **Expected to pass, but didn't**: steps of [`tests/contract/passing.txt`](tests/contract/passing.txt) that no longer pass. Only
  these make the test fail,
- **Newly passing**: steps that pass but aren't on that list yet. Add them to it when your change makes them pass, so they can't
  break again unnoticed,
- why steps can't be reached, and for each step that differs, where its answer differs (`.beatmaps[2].note: recorded "x", got
  "y"`), with what osu! was asked for information.

Where the Rust backend answers differently from the Kotlin backend on purpose, like a CSRF token refused with 403 instead of
401 (Kotlin quirk 1), the step and the answer expected instead are in [`tests/contract/intended.md`](tests/contract/intended.md),
with why. The replay compares those steps with that answer, and the report lists them. It's the only place for such differences.

The unit tests of the comparison itself are in [`tests/contract/compare.rs`](tests/contract/compare.rs), and run with the
replay.

## Building for the servers

CI builds a release binary for arm64 (Graviton) on Amazon Linux 2023, the `backend-arm64` artifact of the
[workflow](../.github/workflows/backend.yml), and the bundle Beanstalk gets, `backend-bundle` (`bnplanner.zip` from
[`bundle.sh`](bundle.sh): the `Procfile`, the binary and `.platform/` with nginx and the certificate and passwords hooks).
`cargo build --release` builds one for your own machine.

The Release workflow deploys it, see [Deploying](../README.md#deploying) and [`docs/rust-switch.md`](../docs/rust-switch.md).
