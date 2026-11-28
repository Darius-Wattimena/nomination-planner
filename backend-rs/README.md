# Backend (Rust)

The rewrite of the Kotlin backend in [`backend/`](../backend) in Rust, see [`docs/rust-rewrite.md`](../docs/rust-rewrite.md).
It answers the same API on the same MongoDB data, so the website doesn't notice which one it talks to.

## Running it locally

You need [Rust](https://rustup.rs) (rustup installs the version in `rust-toolchain.toml` on its own) and MongoDB on
`localhost:27017` without a password, the same as for the Kotlin backend.

```sh
cargo run
```

It listens on port 8080. Check it with:

```sh
curl http://localhost:8080/actuator/health
```

which answers `{"status":"UP"}`, or `{"status":"DOWN"}` with status 503 when MongoDB can't be reached.

## Settings

The keys and defaults are those of the Kotlin backend's
[`application.yml`](../backend/src/main/resources/application.yml), plus `server.port` (8080) and `logging.level.root` (`info`).
Each source overrides the one before:

1. the defaults,
2. `application.yml` in the working directory, or the file `BNPLANNER_CONFIG` names,
3. `/etc/bnplanner/secrets.yml`, written by the Beanstalk hook on AWS,
4. environment variables.

Keys are matched like Spring does, so `osu.client-id`, `osu.clientId` and `OSU_CLIENTID` are the same setting. For example, to
use another port and database:

```sh
SERVER_PORT=8081 MONGODB_DB=bnplanner-test cargo run
```

`RUST_LOG` (like `RUST_LOG=bnplanner=debug,info`) takes the place of `logging.level.root`.

## Discord

Slash commands come in over HTTP instead of JDA's gateway, which needs one more setting, `discord.public-key`, and a change
in Discord's developer portal when switching. See [`src/discord/README.md`](src/discord/README.md).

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

To check the replay itself, run it against the Kotlin backend: build its jar with `./gradlew bootJar` in `backend/`, then

```sh
CONTRACT_KOTLIN_JAR=../backend/build/libs/bnplanner-backend-0.0.1-SNAPSHOT.jar cargo test --test contract -- --nocapture
```

which only reports, to `target/contract-report-kotlin.md` (`JAVA_HOME` picks the Java). 300 of the 316 steps pass there. The
other 16 depend on what the Kotlin test does around steps, which a replay from outside can't: turning off the 30-second
rebuild of the ranked feed (steps 200, 281, 312), and waiting for or holding background work (the admin syncs in 254–264, the
import of missing beatmaps in 270–271, the developer import in 285, the ranked history import in 294–298). The Rust backend will
need a hook for those once it has that work, see the `TODO` in [`tests/contract/replay.rs`](tests/contract/replay.rs).

## Building for the servers

CI builds a release binary for arm64 (Graviton) on Amazon Linux 2023, the `backend-rs-arm64` artifact of the
[workflow](../.github/workflows/backend-rs.yml). `cargo build --release` builds one for your own machine.
