# Where the Rust backend answers differently from the Kotlin backend on purpose

The replay of `contract/` (`tests/contract.rs`) reads the table below: a step listed here is compared with the answer given in
its row instead of the recorded one. This is the only place where the Rust backend knowingly answers differently from the
Kotlin backend. Add a row only for a decided fix, with why, and never change `contract/recorded/` for it.

Columns: the step as `passing.txt` names it, the status, the content type (`-` for none), the body as JSON between backticks
(`""` for an empty body; placeholders work as in the recorded answers), and why.

| Step | Status | Content-Type | Body | Why |
|---|---|---|---|---|
| 138-refused-without-csrf | 403 | application/problem+json | `{"detail":"You are not allowed to do this","status":403,"title":"Forbidden"}` | Kotlin quirk 1: a missing CSRF token answered 401 with an empty body, so the website thought the user had logged out. 403 like every refusal of someone logged in, so the website reloads the session and retries with the new token (`frontend/src/resources/client.ts`) |
| 139-refused-wrong-csrf | 403 | application/problem+json | `{"detail":"You are not allowed to do this","status":403,"title":"Forbidden"}` | Kotlin quirk 1, a wrong CSRF token, as above |
| 140-refused-logout-without-csrf | 403 | application/problem+json | `{"detail":"You are not allowed to do this","status":403,"title":"Forbidden"}` | Kotlin quirk 1, logging out without a CSRF token, as above |
