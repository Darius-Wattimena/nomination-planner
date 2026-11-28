# The contract of the backend

These files record how the Kotlin backend answered every endpoint, for each role, on a known database. The Rust backend in
`backend/`, which replaced it, has to give the same answers, or the website breaks: `backend/tests/contract.rs` replays them
(see "Replaying contract/" in `backend/README.md`, and "Checking it behaves the same" in `docs/rust-rewrite.md`).

```
contract/
  seed/       the database before the first step, one file per MongoDB collection
  osu/        what the fake osu! answers, by request line
  import/     a file the developer import endpoint is given
  recorded/   one file per step: the request and the answer of the Kotlin backend
```

The recording was made by `RecordContractTest.kt` of the Kotlin backend, which is removed; its last commit is the local tag
`kotlin-backend-final`. These files don't change any more: an answer the Rust backend gives differently on purpose goes into
`backend/tests/contract/intended.md`, with why. To record them again anyway, from a checkout of that tag (Java 21):

```powershell
git worktree add ..\kotlin-backend kotlin-backend-final; cd ..\kotlin-backend\backend; $env:RECORD_CONTRACT = "1"; ./gradlew test --tests '*RecordContractTest*'; Remove-Item Env:RECORD_CONTRACT
```

Recording rewrites every file of `recorded/` there. Look at `git diff contract/` before taking it over.

## seed/

Each file is a JSON array of the documents of one collection, named after it (`users.json` is the collection `users`). They are in
[MongoDB Extended JSON](https://www.mongodb.com/docs/manual/reference/mongodb-extended-json/), relaxed: plain numbers are
32-bit integers, `{"$date": "2024-01-01T10:00:00Z"}` is a date, `{"$oid": "..."}` an ObjectId and `{"$numberLong": "5000001"}` a
64-bit integer. Kotlin reads them with `Document.parse`; in Rust, `bson::Bson::try_from(serde_json::Value)` reads the same.

The seed has to be in MongoDB **before the backend starts**: some of it is only read then, like how far the ranked history import
got (`historyImport`). The Kotlin test loads it before the application starts, and once more right before the first step (the
shared test setup empties the database in between).

| Collection | What is in it |
|---|---|
| `users` | Every role and combination below, with string ids as stored |
| `beatmaps2` | 13 beatmaps in every status, in the current format (`_id` and user ids as numbers, status as its priority number) |
| `migrations` | Says `beatmaps2` is the collection in use, so the old `beatmaps` collection is never read or written |
| `beatmapEvents` | The history of some beatmaps, with fixed ObjectIds, including two events at the same moment and events of a beatmap that is not on the planner (`999999`) |
| `roleHistory` | Six role changes of the staff log and of osu! |
| `historyImport` | The progress of the ranked history import, halfway |
| `historyGuesses`, `historyNominations` | Of the ranked history import, a guess for beatmap 201 |
| `discord` | Three channels following beatmaps. Discord is off in the recording, so nothing reads them |

### Users

| Id | Name | Gamemodes and roles | Logs in as |
|---|---|---|---|
| 1 | Viewer | osu Mapper | `VIEWER` |
| 2 | Editor | osu Nominator | `EDITOR` |
| 3 | Admin | mania NominationAssessment | `ADMIN` |
| 2369776 | Developer | none, a developer by `planner.developers` | `DEVELOPER` |
| 10 | Mapper Ten | none | |
| 11 | Probie | taiko Probation | `PROBATION` |
| 12 | Nina | osu and fruits Nominator | |
| 13 | Nat All | NominationAssessment in all four | |
| 14 | Formerly | taiko Nominator, osu Former | |
| 15 | Old Timer | mania Former | `FORMER` |
| 16 | RESTRICTED | none, `restricted: true` | `RESTRICTED` |
| 17 | Interested | none, interests taiko and mania | |
| 18 | aFormer | fruits and osu Former, `restricted: false`, sorts first by lowercase name | |
| 19 | Mixed | mania Probation, osu Former | |

Not users: 0 (the missing nominator), 777 and 888 (only in events and nominators, shown as "Unknown"), 999 (a mapper who isn't a
user, shown with the `mapperName` of the beatmap).

### Beatmaps

| Id | Status | What it shows |
|---|---|---|
| 101 | Pending | One nominator, the second spot missing (left out of `by`) |
| 102 | Nominated | A note, one of two nominated, a history |
| 103 | Qualified | osu and taiko, `main: ["osu"]` |
| 104 | Disqualified | Both nominated, a note |
| 105 | Reset | No nominators at all (`by: []`) |
| 106 | Unfinished | Mapped by someone who isn't a user |
| 107 | Pending | A missing nominator in front of a real one, two main gamemodes, the same `updated` as 101 |
| 201 | Ranked | Two gamemodes, both `guessed` |
| 202 | Ranked | Three nominators, mapped by someone who isn't a user |
| 203 | Ranked | No ranked date, a nominator who isn't a user |
| 204 | Ranked | Ranked at a time with milliseconds |
| 301, 302 | Graved | |

## osu/

What the fake osu! answers. Each file is an object from request line to answer:

```json
{
  "#": "Keys starting with # are comments",
  "GET /api/v2/beatmapsets/500": {"status": 200, "body": {"id": 500, "...": "..."}},
  "GET /groups/7": {"status": 200, "body": "<html>... a string is sent as it is ...</html>"}
}
```

- A request line is the method, a space, and the path with its query, as osu!'s client sends it. Brackets may be sent
  percent-encoded (`types%5B%5D=nominate`), so a fake osu! should match the request line with `%5B` and `%5D` decoded. A body that
  is a string is sent as it is, any other body as JSON. Every answer has `Content-Type: application/json`, also the HTML pages
  (osu!'s client doesn't mind). Anything else is answered `404` with `{"error":null}`.
- `<now>` is the moment the answers are loaded, `<today-30>` the day 30 days before today (UTC), for the search of the nominations
  of the last 30 days.
- `login.json` is only served while someone logs in, on top of the others, with `{osuId}` replaced by the id of who logs in. The
  user lookup during a login answers 503, so the planner keeps the user as the seed has them.
- `POST /oauth/token` (in `token.json`) gives the planner's own token `client-token`, used by everything that runs in the
  background. A logged-in user's own token is `access-{osuId}`.

## Logging in as a role

Every request of a role carries the session cookie and CSRF token of a browser that logged in as that user. Logging in goes
through the real osu! login against the fake osu!, the same way for every role:

1. `GET /oauth2/authorization/osu?returnTo=/` answers `302` to `<osu>/oauth/authorize?...&state=S...` with a session cookie.
2. While osu! answers as `osu/login.json` tells for that user: `GET /login/oauth2/code/osu?code=code&state=S` with that cookie
   answers `302` to `http://localhost:3000/`, with a new session cookie.
3. `GET /v2/session` with the new cookie answers the `csrfToken`, sent as `X-CSRF-TOKEN` with every request of that role.

The roles follow from the seed, nothing else is set up: `VIEWER` is user 1, `EDITOR` 2, `ADMIN` 3, `DEVELOPER` 2369776,
`PROBATION` 11, `FORMER` 15, `RESTRICTED` 16 (see the table of users), `NOBODY` sends no cookie and no token. All of them log in
before the first step; those logins are not recorded and nothing they cause is part of a step. One more browser logs in as
`VIEWER` right before the logout (`VIEWER-other-browser`), so the other `VIEWER` steps stay logged in. Steps 301 to 307 record
logging in itself.

The backend runs with these settings (`backend/src/test/resources/application.yml` and `ApiTest`): osu! client id `14229`,
secret `made-up-secret`, `login.website-url: http://localhost:3000`, `planner.developers: "2369776"`,
`planner.wait-millis: 400` (how long `/v2/planner/wait` waits), CORS for `http://localhost:3000` and `http://localhost:8080`,
Discord and every background task off.

## recorded/

One file per step, `NNN-short-name.json`, run in the order of their numbers, each on the state the steps before left. Their shape, with every field that can be there:

```json
{
  "step": 160,
  "name": "note",
  "as": "EDITOR",
  "request": {
    "method": "PATCH",
    "path": "/v2/beatmap/101/note",
    "query": "since=<token:158>",
    "headers": {"Content-Type": "text/plain", "Cookie": "PLANNER_SESSION=<session:EDITOR>", "X-CSRF-TOKEN": "<csrf:EDITOR>"},
    "body": "Needs a second look"
  },
  "answerAfterStep": 161,
  "response": {
    "status": 200,
    "contentType": null,
    "headers": {"Cache-Control": "no-cache, no-store, max-age=0, must-revalidate", "...": "..."},
    "body": ""
  },
  "osuRequests": ["GET /api/v2/beatmapsets/500 [Bearer access-2]"],
  "discord": []
}
```

- `as`: the role of the browser, see above.
- `request.query`: as sent, left out without one. `request.headers`: what matters of the request. `Cookie` names the browser
  (`<session:EDITOR>`, `<session:VIEWER-other-browser>`, or `<session:browser-of-step-NNN>` for the cookie the answer of step NNN
  set). `X-CSRF-TOKEN` is `<csrf:...>` for the token of that browser, any other value is sent as it is.
- `request.body`: parsed JSON when sent as JSON (and it is JSON), otherwise the text. `{"gzippedFile": "import/ranked-export.json"}`
  means that file gzipped, `{"gzippedText": "..."}` that text gzipped.
- `answerAfterStep`: only for the long-poll. Send this request, perform step N while it waits, then read its answer.
- `response.contentType`: the `Content-Type` header as it is, `null` without one.
- `response.headers`: of `Location`, `Set-Cookie` (a list), `Content-Disposition`, the `Access-Control-Allow-*` headers,
  `Cache-Control`, `X-Content-Type-Options` and `X-Frame-Options`, those that were there.
- `response.body`: `""` when empty, parsed JSON when the content type has `json` in it, otherwise the text. With
  `"bodyEncoding": "gzip"` the answer was gzipped and `body` is what is in it (the export).
- `osuRequests`: what the backend asked osu! during the step (and the background work it waited for), with the `Authorization`
  in brackets, which shows whose token was used. For information, another backend may ask in another order or way.
- `discord`: the messages the Kotlin backend sent (Discord itself is off, a recorder takes its place). For information, for
  when the Discord messages are ported.

### Placeholders

What differs every run is replaced by a placeholder. A placeholder in a recorded answer matches any value of its kind.

| Placeholder | Stands for |
|---|---|
| `<now>` | A time of this run, as text (from 5 minutes before the start until 5 minutes after the step), like times of changes |
| `<now:seconds>` | The same as seconds since 1970, in the ranked feed (`r`, `a`) |
| `<token>` | A feed token, first answered in this step |
| `<token:NNN>` | The same token as step NNN answered first. In a request: send the token **your** backend answered in step NNN |
| `<csrf>` | The `csrfToken` of `/v2/session` |
| `<session>` | The value of any cookie set (`PLANNER_SESSION`, Tomcat's `JSESSIONID`) |
| `<state:NNN>` | The OAuth state in the `Location` of step NNN. In a request: the state your backend gave in step NNN |
| `<code-challenge>` | The PKCE code challenge of a login |
| `<planner>` | The address of the backend (`http://localhost:<port>`) |
| `<osu>` | The address of the fake osu! |
| `<today>`, `<today-30>` | Today (UTC) as `2026-11-28`, and 30 days before |

Feed tokens are opaque to the website, so another backend may make them as it likes: only compare that there is a token, and
use its own tokens in later requests. That two steps answered the same token (`<token:NNN>` in an answer) is a property of the
Kotlin backend, not something to match.

### Arrays compared as sets

Some arrays have an order that means nothing. They are recorded sorted, so sort them the same way before comparing:

- `/v2/planner` and `/v2/planner/wait`: `users` by `osuId`, `removed`, and `beatmaps` by `id` when `isComplete` is false.
- `/v2/planner/ranked`: `removed`, and `beatmaps` by `i` when `isComplete` is false. `names` is an object.
- `/v2/developer/export`: `users` by `osuId`, `roleHistory` by its JSON text.

Every other array keeps its order: the full planner and ranked feed, the tables, events, former nominators and pairings are sorted
by the backend.

### Replaying it in Rust

1. Start MongoDB with a database of its own, load `seed/`, and only then start the backend, with the settings above.
2. Start a fake osu! that serves `osu/` as described, and point the backend's osu! address at it.
3. Log in each role as described above and keep its cookie and CSRF token.
4. Go through `recorded/` in order. Build each request from the file, putting in the real cookie, CSRF token, feed tokens and
   states. Compare status, content type and body after the rules above. Times in bodies are best compared as times
   (`2024-04-01T10:00:00.500Z` and `2024-04-01T10:00:00.5Z` are the same), although Jackson writes them as recorded.
5. Wait for the background work as the Kotlin test does (below), before the next step.

What the Kotlin test does around some steps, which a replay has to do as well:

- **The ranked feed is always current.** The Kotlin backend puts the full ranked feed together at most every 30 seconds while
  ranked beatmaps change, so its answer would depend on how fast the steps run. The test turns that off.
- **Background syncs are finished** before the next step: the admin syncs of users, beatmaps and group members, and the import
  of missing beatmaps (`osuRequests` shows what they asked).
- **Background work is held** while some steps are answered, so their answers are always the same: the import of missing beatmaps
  (steps `import-missing` to `sync-waiting-while-searching`, released at the end of that last one), the developer import
  (`import-start` to `import-while-running`) and the ranked history import (`history-start` to `history-stop`, and
  `history-modes`). While held, a status says `"running": true` and has no `phase`. Each is released and finished at the end of
  the last step of its group, before the next step.

### The steps

| Steps | What |
|---|---|
| 001–014 | Health, `/v2/session` for every role, unknown paths, forged cookie, an `Authorization` header |
| 015–035 | The planner feed, ranked feed, former nominators and long-poll: anonymous, full, unknown and old tokens, unchanged, timing out |
| 036–095 | Every beatmap, events, count and table with every filter and wrong input, pairings |
| 096–147 | Refused: every change anonymous and with the highest role that may not, a former and restricted user, CSRF, CORS |
| 148–157 | Interests |
| 158–174 | Notes, with the long-poll answering a change (159 waits for 160) |
| 175–198 | Nominators: joining, replacing, leaving, adding and removing a mode, three nominators, guessed modes, conflicts |
| 199–214 | Statuses, with the planner and ranked feeds since before |
| 215–230 | Adding beatmaps, with a mapper unknown to the planner and one unknown to osu! |
| 231–241 | Syncing beatmaps, also when osu! is unavailable or doesn't know it |
| 242–248 | Deleting beatmaps |
| 249–272 | Admin: user, beatmap and group syncs, importing missing beatmaps, the weekly summary |
| 273–300 | Developer: export, import, the ranked history import |
| 301–310 | Logging in (with a page to return to, one outside the website, refused at osu!), logging out |
| 311–316 | The end state: full feeds, tables and former nominators |

After every change, reads show what changed: the beatmap, its events, and the planner or ranked feed since a token from before.

## Not recorded

- **Discord's slash commands**: Discord is off in the tests, and they aren't endpoints of the planner.
- **The weekly summary's beatmaps that went quiet**: it works with the current time against the fixed times of the seed, so only
  what changed during the run shows up ("for 0 days").
- **A login osu! no longer accepts** (`401` "Please log in again") and **an unexpected error** (`500`): neither can be caused
  through the endpoints on this database. `LoginApiTest` and `SecurityApiTest` cover them.
- **A ranked feed token of an earlier run with the same ranked beatmaps**, which the Kotlin backend answers with only the names:
  the content part of the token is Kotlin's own, so a recording would only tie another backend to it. A made-up one is recorded
  (`ranked-token-of-another-run`), which gives the full feed.
- **Concurrent changes** (two people changing the same beatmap at once): not reproducible through a recording.

## Kotlin behaviour that looks like a bug

Recorded as the Kotlin backend does it. Whether the Rust backend copies it is a decision to make, the website may depend on
some of it.

1. **A missing or wrong CSRF token answers `401` with an empty body** through a real server (steps 138–140), where the tests with
   MockMvc see `403`. The error page that Spring Security sends to isn't allowed for the request anymore. The website then thinks
   the user isn't logged in.
2. **Every anonymous request to a protected endpoint creates a session** (`Set-Cookie: PLANNER_SESSION`, stored in MongoDB), and
   with it a Tomcat session (`JSESSIONID`) through the error page, for example step 015. Spring Security saves the request to
   return to it after logging in, which this API never does. Anyone can fill the `sessions` collection this way. Requests
   refused for a missing CSRF token also get a `JSESSIONID` (step 138).
3. **Replacing an open spot by an open spot** (`old=0&new=0`, step 188) changes nothing, but still moves `dateUpdated` to now,
   moves the gamemode to the end, wakes everyone waiting for the planner and sends a Discord message with only the gamemodes.
4. **Syncing a beatmap osu! doesn't know** (step 236) answers `200` with the beatmap as it was, where adding one answers `404`
   "osu! doesn't know beatmap". Syncing a ranked beatmap (step 234) also answers `200` without asking osu!.
5. **The answer of adding a beatmap has its times with more precision** than reading it afterwards: it isn't rounded to
   milliseconds the way stored beatmaps are (both recorded as `<now>`).
6. **The full ranked feed can be up to 30 seconds old** right after a change of a ranked beatmap (turned off in the recording, see
   above). The comment says this is meant, while the website then shows a ranked beatmap as still ranked.
7. **Logging in as a restricted user works** (step 009), with viewer rights.
8. `/v2/unknown` answers `404` "No static resource v2/unknown." for someone logged in, and `401` for anyone else (steps 010, 011).
