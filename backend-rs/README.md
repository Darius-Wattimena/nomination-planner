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

## Building for the servers

CI builds a release binary for arm64 (Graviton) on Amazon Linux 2023, the `backend-rs-arm64` artifact of the
[workflow](../.github/workflows/backend-rs.yml). `cargo build --release` builds one for your own machine.
