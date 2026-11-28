package nl.greaper.bnplanner.contract

import nl.greaper.bnplanner.service.HistoryImportService
import nl.greaper.bnplanner.service.OsuJobs
import nl.greaper.bnplanner.service.RankedService
import nl.greaper.bnplanner.service.TransferService
import nl.greaper.bnplanner.support.ApiTest
import nl.greaper.bnplanner.support.FakeOsu
import nl.greaper.bnplanner.support.TestMongo
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.BeforeEach
import org.junit.jupiter.api.Test
import org.springframework.test.annotation.DirtiesContext
import org.springframework.test.context.DynamicPropertyRegistry
import org.springframework.test.context.DynamicPropertySource
import org.springframework.test.util.AopTestUtils
import tools.jackson.databind.JsonNode
import tools.jackson.databind.node.JsonNodeFactory
import tools.jackson.module.kotlin.jacksonMapperBuilder
import java.io.ByteArrayOutputStream
import java.io.File
import java.net.URI
import java.net.http.HttpClient
import java.net.http.HttpRequest
import java.net.http.HttpResponse
import java.time.Duration
import java.util.concurrent.CompletableFuture
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ExecutorService
import java.util.concurrent.TimeUnit
import java.util.zip.GZIPOutputStream

/**
 * Calls every endpoint as each role on the database of contract/seed, with osu! answering as contract/osu tells, and compares the
 * answers with contract/recorded. With the environment variable RECORD_CONTRACT=1 it records them again instead.
 *
 * These are the answers another backend has to give to work with the website, see contract/README.md.
 */
@DirtiesContext
class RecordContractTest : ApiTest() {
    companion object {
        /** Before the application starts, as some of it is only read then, like how far the ranked history import got */
        @JvmStatic
        @DynamicPropertySource
        fun seed(registry: DynamicPropertyRegistry) {
            TestMongo.clear()
            ContractSeed.load(TestMongo.raw)
            registry.add("contract.seeded") { "true" }
        }

        private const val WEBSITE = "http://localhost:3000"
        private const val OTHER_WEBSITE = "http://localhost:3001"
    }

    /** Who is logged in, by the osu! id the seed has them with */
    enum class Who(
        val osuId: String?,
    ) {
        NOBODY(null),
        VIEWER("1"),
        EDITOR("2"),
        ADMIN("3"),
        DEVELOPER("2369776"),
        PROBATION("11"),
        FORMER("15"),
        RESTRICTED("16"),
    }

    /** A browser that logged in */
    data class Login(
        val cookie: String,
        val csrf: String,
    )

    private val client: HttpClient =
        HttpClient
            .newBuilder()
            .version(HttpClient.Version.HTTP_1_1)
            .followRedirects(HttpClient.Redirect.NEVER)
            .build()
    private val kotlinJson = jacksonMapperBuilder().build()
    private val nodes = JsonNodeFactory.instance
    private val logins = mutableMapOf<Who, Login>()
    private lateinit var recorder: ContractRecorder

    private val jobs: OsuJobs get() = context.getBean(OsuJobs::class.java)
    private val transfer: TransferService get() = context.getBean(TransferService::class.java)
    private val history: HistoryImportService get() = context.getBean(HistoryImportService::class.java)

    /** ApiTest started with its own users, this starts over with the seed */
    @BeforeEach
    fun seedAgain() {
        TestMongo.clear()
        ContractSeed.load(TestMongo.raw)
        beatmaps.load()
        users.forgetInMemoryUsers()
        users.list().forEach { users.addInMemoryUser(it) }
        FakeOsu.reset()
        ContractOsu.serveAll()
        recorder = ContractRecorder("http://localhost:$serverPort", FakeOsu.url)
        alwaysRebuildRankedFeed()
    }

    /**
     * The ranked feed is put together at most every 30 seconds while ranked beatmaps change, so what it answers would depend on how
     * fast this runs. Without that, a full feed always has the current ranked beatmaps.
     */
    private fun alwaysRebuildRankedFeed() {
        val service = AopTestUtils.getUltimateTargetObject<Any>(context.getBean(RankedService::class.java))
        service.javaClass
            .getDeclaredField("rebuildEveryMillis")
            .apply { isAccessible = true }
            .setLong(service, 0)
    }

    // Sending

    private fun send(
        request: ContractRequest,
        sentHeaders: Map<String, String> = emptyMap(),
    ): ContractAnswer {
        val builder =
            HttpRequest
                .newBuilder(URI.create("http://localhost:$serverPort${request.uri}"))
                .timeout(Duration.ofSeconds(30))
                .method(
                    request.method,
                    request.body?.let { HttpRequest.BodyPublishers.ofByteArray(it) } ?: HttpRequest.BodyPublishers.noBody(),
                )
        (request.headers + sentHeaders).forEach { (name, value) -> builder.header(name, value) }
        val response = client.send(builder.build(), HttpResponse.BodyHandlers.ofByteArray())

        return ContractAnswer(response.statusCode(), response.headers().map(), response.body())
    }

    private fun cookie(session: String) = mapOf("Cookie" to "PLANNER_SESSION=$session")

    private fun sessionOf(answer: ContractAnswer): String? =
        answer.headers("Set-Cookie").firstNotNullOfOrNull { Regex("^PLANNER_SESSION=([^;]+)").find(it)?.groupValues?.get(1) }

    private fun stateOf(answer: ContractAnswer): String = Regex("[?&]state=([^&]+)").find(answer.header("Location")!!)!!.groupValues[1]

    /** Logs in with osu! like a browser does, which isn't recorded */
    private fun logIn(osuId: String): Login {
        val start = send(ContractRequest("GET", "/oauth2/authorization/osu", "returnTo=/"))
        val first = sessionOf(start)!!
        val callback =
            ContractOsu.whileLoggingIn(osuId) {
                send(ContractRequest("GET", "/login/oauth2/code/osu", "code=code&state=${stateOf(start)}"), cookie(first))
            }
        assertEquals("$WEBSITE/", callback.header("Location"), "Logging in as $osuId: ${callback.status} ${callback.text}")
        val session = sessionOf(callback) ?: first
        val csrf = send(ContractRequest("GET", "/v2/session"), cookie(session)).json().get("csrfToken").stringValue()

        return Login(session, csrf)
    }

    /** Runs the work, and records it as the next step */
    private fun step(
        name: String,
        who: Who,
        method: String,
        path: String,
        query: String? = null,
        json: String? = null,
        text: String? = null,
        bytes: ByteArray? = null,
        recordedBody: JsonNode? = null,
        contentType: String? = null,
        headers: Map<String, String> = emptyMap(),
        /** The token sent along with changes, null sends none */
        csrf: String? = SESSION_CSRF,
        /** Another browser of the same user */
        login: Pair<String, Login>? = null,
        /** What happens in the background because of it, which is waited for */
        afterwards: () -> Unit = {},
    ): ContractAnswer {
        val number = recorder.next()
        val (request, sent) = prepare(who, method, path, query, json, text, bytes, recordedBody, contentType, headers, csrf, login)
        FakeOsu.requests.clear()
        discord.sent.clear()
        val answer = send(request, sent)
        afterwards()
        recorder.record(number, name, who.name, request, answer, osuRequests(), discordMessages())
        return answer
    }

    /** Sends the request, and records its answer once the work of the next steps is done */
    private fun stepWhile(
        name: String,
        who: Who,
        path: String,
        query: String,
        work: () -> Unit,
    ): ContractAnswer {
        val number = recorder.next()
        val (request, sent) = prepare(who, "GET", path, query, null, null, null, null, null, emptyMap(), null, null)
        val answer = CompletableFuture.supplyAsync { send(request, sent) }
        // It is waiting by then
        Thread.sleep(200)
        work()
        val done = answer.get(10, TimeUnit.SECONDS)
        recorder.record(number, name, who.name, request, done, emptyList(), emptyList(), answerAfterStep = number + 1)
        return done
    }

    private fun prepare(
        who: Who,
        method: String,
        path: String,
        query: String?,
        json: String?,
        text: String?,
        bytes: ByteArray?,
        recordedBody: JsonNode?,
        contentType: String?,
        headers: Map<String, String>,
        csrf: String?,
        login: Pair<String, Login>?,
    ): Pair<ContractRequest, Map<String, String>> {
        val body = json?.toByteArray() ?: text?.toByteArray() ?: bytes
        val type =
            contentType ?: if (json != null) {
                "application/json"
            } else if (text != null) {
                "text/plain"
            } else {
                null
            }
        val recorded = headers.toMutableMap()
        type?.let { recorded["Content-Type"] = it }
        val sent = mutableMapOf<String, String>()

        val session = login ?: who.takeIf { it != Who.NOBODY }?.let { it.name to logins.getValue(it) }
        if (session != null) {
            val (label, browser) = session
            recorded["Cookie"] = "PLANNER_SESSION=<session:$label>"
            sent.putAll(cookie(browser.cookie))
            when (csrf) {
                null -> {}

                SESSION_CSRF -> {
                    recorded["X-CSRF-TOKEN"] = "<csrf:$label>"
                    sent["X-CSRF-TOKEN"] = browser.csrf
                }

                else -> {
                    recorded["X-CSRF-TOKEN"] = csrf
                }
            }
        }

        return ContractRequest(method, path, query, recorded, body, recordedBody) to sent
    }

    private fun osuRequests(): List<String> =
        FakeOsu.requests.map { request ->
            val uri = request.uri.replace("%5B", "[").replace("%5D", "]")
            val authorization = request.header("Authorization")?.let { " [$it]" }.orEmpty()
            "${request.method} $uri$authorization"
        }

    private fun discordMessages(): List<JsonNode> = discord.sent.toList().map { kotlinJson.valueToTree(it) }

    /** Keeps the background work of a service waiting until released, so what it answers meanwhile is always the same */
    private fun block(service: Any): CountDownLatch {
        val target = AopTestUtils.getUltimateTargetObject<Any>(service)
        val executor =
            target.javaClass
                .getDeclaredField("executor")
                .apply { isAccessible = true }
                .get(target) as ExecutorService
        val waiting = CountDownLatch(1)
        val release = CountDownLatch(1)
        executor.execute {
            waiting.countDown()
            release.await()
        }
        waiting.await()
        return release
    }

    private fun gzip(bytes: ByteArray): ByteArray =
        ByteArrayOutputStream()
            .also { out -> GZIPOutputStream(out).use { it.write(bytes) } }
            .toByteArray()

    private fun importFile(name: String) = File(ContractFiles.root, "import/$name").readBytes()

    private fun gzippedFile(name: String) = nodes.objectNode().put("gzippedFile", "import/$name")

    private fun gzippedText(text: String) = nodes.objectNode().put("gzippedText", text)

    // Shorthands

    private fun get(
        name: String,
        who: Who,
        path: String,
        query: String? = null,
    ) = step(name, who, "GET", path, query)

    private fun beatmap(
        name: String,
        id: String,
    ) = get(name, Who.VIEWER, "/v2/beatmap/$id")

    private fun events(
        name: String,
        id: String,
    ) = get(name, Who.VIEWER, "/v2/beatmap/$id/events")

    private fun planner(
        name: String,
        since: String? = null,
    ) = get(name, Who.VIEWER, "/v2/planner", since?.let { "since=$it" })

    private fun ranked(
        name: String,
        since: String? = null,
    ) = get(name, Who.VIEWER, "/v2/planner/ranked", since?.let { "since=$it" })

    private fun plannerToken(name: String) = recorder.tokenOf(planner(name))

    private fun rankedToken(name: String) = recorder.tokenOf(ranked(name))

    @Test
    fun `The backend gives the recorded answers`() {
        Who.entries.filter { it != Who.NOBODY }.forEach { logins[it] = logIn(it.osuId!!) }

        sessions()
        feeds()
        readBeatmaps()
        refused()
        changeInterests()
        changeNotes()
        changeNominators()
        changeStatuses()
        addBeatmaps()
        syncBeatmaps()
        deleteBeatmaps()
        admin()
        developer()
        logins()
        finalState()

        val problems = recorder.finish()
        assertTrue(
            problems.isEmpty(),
            "The backend no longer gives the answers of contract/recorded (record them again with RECORD_CONTRACT=1 when that is " +
                "on purpose):\n" + problems.joinToString("\n"),
        )
    }

    private fun sessions() {
        get("health", Who.NOBODY, "/actuator/health")
        get("session-anonymous", Who.NOBODY, "/v2/session")
        Who.entries.filter { it != Who.NOBODY }.forEach { get("session-${it.name.lowercase()}", it, "/v2/session") }
        get("unknown-path-anonymous", Who.NOBODY, "/v2/unknown")
        get("unknown-path", Who.VIEWER, "/v2/unknown")
        get("actuator-env-anonymous", Who.NOBODY, "/actuator/env")
        step("forged-session-cookie", Who.NOBODY, "GET", "/v2/planner", headers = mapOf("Cookie" to "PLANNER_SESSION=made-up"))
        step("authorization-header-ignored", Who.NOBODY, "GET", "/v2/planner", headers = mapOf("Authorization" to "Bearer made-up"))
    }

    private fun feeds() {
        get("planner-anonymous", Who.NOBODY, "/v2/planner")
        val token = plannerToken("planner-full")
        planner("planner-unknown-token", "made-up")
        planner("planner-token-of-another-run", "00000000-0000-0000-0000-000000000000/5/7")
        planner("planner-since-unchanged", token)

        get("ranked-anonymous", Who.NOBODY, "/v2/planner/ranked")
        val rankedToken = rankedToken("ranked-full")
        ranked("ranked-since-unchanged", rankedToken)
        ranked("ranked-unknown-token", "made-up")
        ranked("ranked-token-of-another-run", "00000000-0000-0000-0000-000000000000/5/7/0123456789abcdef01234567")

        get("former-anonymous", Who.NOBODY, "/v2/planner/former")
        get("former-all", Who.VIEWER, "/v2/planner/former")
        listOf("osu", "taiko", "fruits", "mania").forEach { get("former-$it", Who.VIEWER, "/v2/planner/former", "gamemode=$it") }
        get("former-unknown-gamemode", Who.VIEWER, "/v2/planner/former", "gamemode=catch")

        get("wait-anonymous", Who.NOBODY, "/v2/planner/wait")
        get("wait-without-token", Who.VIEWER, "/v2/planner/wait")
        get("wait-unknown-token", Who.VIEWER, "/v2/planner/wait", "since=made-up")
        get("wait-times-out", Who.VIEWER, "/v2/planner/wait", "since=$token")
    }

    private fun readBeatmaps() {
        get("beatmap-anonymous", Who.NOBODY, "/v2/beatmap/101")
        listOf(
            "101",
            "102",
            "103",
            "104",
            "105",
            "106",
            "107",
            "201",
            "202",
            "203",
            "204",
            "301",
            "302",
        ).forEach { beatmap("beatmap-$it", it) }
        beatmap("beatmap-unknown", "999")
        beatmap("beatmap-not-a-number", "abc")

        get("events-anonymous", Who.NOBODY, "/v2/beatmap/102/events")
        listOf("102", "103", "104", "201", "302").forEach { events("events-$it", it) }
        events("events-none", "101")
        events("events-not-on-planner", "999999")

        val count = "/v2/beatmap/count"
        get("count-anonymous", Who.NOBODY, count, "page=PENDING")
        listOf("PENDING", "RANKED", "GRAVEYARD").forEach { get("count-${it.lowercase()}", Who.VIEWER, count, "page=$it") }
        get("count-search", Who.VIEWER, count, "page=PENDING&search=ghost")
        get("count-search-ignores-case", Who.VIEWER, count, "page=PENDING&search=ARTIST%2010")
        get("count-nominators", Who.VIEWER, count, "page=PENDING&nominators=2,12")
        get("count-nominators-repeated", Who.VIEWER, count, "page=PENDING&nominators=2&nominators=3")
        get("count-missing-nominator", Who.VIEWER, count, "page=PENDING&nominators=0")
        get("count-gamemodes", Who.VIEWER, count, "page=RANKED&gamemodes=taiko")
        get("count-gamemodes-several", Who.VIEWER, count, "page=PENDING&gamemodes=osu,mania")
        get("count-everything", Who.VIEWER, count, "page=PENDING&search=artist&nominators=12&gamemodes=fruits")
        get("count-empty-filters", Who.VIEWER, count, "page=PENDING&search=&nominators=&gamemodes=")
        get("count-without-page", Who.VIEWER, count)
        get("count-unknown-page", Who.VIEWER, count, "page=LOVED")
        get("count-unknown-gamemode", Who.VIEWER, count, "page=PENDING&gamemodes=catch")

        val table = "/v2/beatmap/find/table"
        get("table-anonymous", Who.NOBODY, table, "page=PENDING&pageNumber=1&pageLimit=TEN")
        get("table-pending", Who.VIEWER, table, "page=PENDING&pageNumber=1&pageLimit=TEN")
        get("table-pending-five-at-most", Who.VIEWER, table, "page=PENDING&pageNumber=1&pageLimit=TEN&gamemodes=osu&search=a")
        get("table-ranked", Who.VIEWER, table, "page=RANKED&pageNumber=1&pageLimit=TWENTY")
        get("table-graveyard", Who.VIEWER, table, "page=GRAVEYARD&pageNumber=1&pageLimit=FIFTY")
        get("table-filtered", Who.VIEWER, table, "page=PENDING&pageNumber=1&pageLimit=TEN&nominators=12&gamemodes=fruits,osu")
        get("table-search-mapper", Who.VIEWER, table, "page=PENDING&pageNumber=1&pageLimit=TEN&search=nina")
        get("table-second-page", Who.VIEWER, table, "page=PENDING&pageNumber=2&pageLimit=TEN")
        get("table-page-zero", Who.VIEWER, table, "page=RANKED&pageNumber=0&pageLimit=TEN")
        get("table-negative-page", Who.VIEWER, table, "page=RANKED&pageNumber=-1&pageLimit=TEN")
        get("table-unknown-limit", Who.VIEWER, table, "page=PENDING&pageNumber=1&pageLimit=HUNDRED")
        get("table-without-page-number", Who.VIEWER, table, "page=PENDING&pageLimit=TEN")
        get("table-page-number-not-a-number", Who.VIEWER, table, "page=PENDING&pageNumber=one&pageLimit=TEN")

        get("pairing-anonymous", Who.NOBODY, "/v2/profile/2/pairing")
        listOf("2", "12", "3", "14").forEach { get("pairing-$it", Who.VIEWER, "/v2/profile/$it/pairing") }
        get("pairing-missing-nominator", Who.VIEWER, "/v2/profile/0/pairing")
        get("pairing-unknown-user", Who.VIEWER, "/v2/profile/999/pairing")
    }

    /** Not logged in, without the role, or without the token against cross-site requests. Nothing changes. */
    private fun refused() {
        data class Change(
            val name: String,
            val method: String,
            val path: String,
            val query: String? = null,
            val json: String? = null,
            val text: String? = null,
            /** The highest role that may not do this */
            val below: Who,
        )

        val changes =
            listOf(
                Change("interests", "PUT", "/v2/profile/me/interests", json = """["osu"]""", below = Who.NOBODY),
                Change("add", "POST", "/v2/beatmap/add", json = """{"osuId":"500","gamemodes":["osu"]}""", below = Who.VIEWER),
                Change("sync", "POST", "/v2/beatmap/101/sync", below = Who.VIEWER),
                Change("nominator", "PATCH", "/v2/beatmap/101/osu/nominator", "old=0&new=12", below = Who.VIEWER),
                Change("note", "PATCH", "/v2/beatmap/101/note", text = "Refused", below = Who.VIEWER),
                Change("status", "PATCH", "/v2/beatmap/101/status", "new=Graved", below = Who.EDITOR),
                Change("delete", "DELETE", "/v2/beatmap/301", below = Who.EDITOR),
                Change("weekly-summary", "POST", "/v2/admin/weekly-summary/preview", below = Who.EDITOR),
                Change("sync-users", "POST", "/v2/admin/sync/users/ids", json = """["1"]""", below = Who.EDITOR),
                Change("sync-pending", "POST", "/v2/admin/sync/beatmaps/pending", below = Who.EDITOR),
                Change("sync-groups", "POST", "/v2/admin/sync/users/groups", below = Who.EDITOR),
                Change("import-missing", "POST", "/v2/admin/sync/beatmaps/missing", below = Who.EDITOR),
                Change("sync-waiting", "GET", "/v2/admin/sync/waiting", below = Who.EDITOR),
                Change("export", "GET", "/v2/developer/export", below = Who.ADMIN),
                Change("import", "POST", "/v2/developer/import", text = "{}", below = Who.ADMIN),
                Change("import-status", "GET", "/v2/developer/import", below = Who.ADMIN),
                Change("history-status", "GET", "/v2/developer/history", below = Who.ADMIN),
                Change("history-start", "POST", "/v2/developer/history/start", below = Who.ADMIN),
                Change("history-modes", "POST", "/v2/developer/history/modes", below = Who.ADMIN),
                Change("history-stop", "POST", "/v2/developer/history/stop", below = Who.ADMIN),
            )

        changes.forEach { change ->
            val roles = listOf(Who.NOBODY, change.below).distinct()
            roles.forEach { who ->
                val suffix = if (who == Who.NOBODY) "anonymous" else "as-${who.name.lowercase()}"
                step("refused-${change.name}-$suffix", who, change.method, change.path, change.query, change.json, change.text)
            }
        }
        step("refused-admin-as-viewer", Who.VIEWER, "GET", "/v2/admin/sync/waiting")
        step("refused-editor-as-former", Who.FORMER, "PATCH", "/v2/beatmap/101/note", text = "Refused")
        step("refused-editor-as-restricted", Who.RESTRICTED, "PATCH", "/v2/beatmap/101/note", text = "Refused")
        step("refused-without-csrf", Who.EDITOR, "PATCH", "/v2/beatmap/101/note", text = "Refused", csrf = null)
        step("refused-wrong-csrf", Who.EDITOR, "PATCH", "/v2/beatmap/101/note", text = "Refused", csrf = "made-up")
        step("refused-logout-without-csrf", Who.EDITOR, "POST", "/v2/logout", csrf = null)
        beatmap("beatmap-101-unchanged", "101")

        // Cross-origin requests of the website, and of others
        val preflight =
            mapOf("Access-Control-Request-Method" to "PATCH", "Access-Control-Request-Headers" to "x-csrf-token,content-type")
        step("cors-preflight", Who.NOBODY, "OPTIONS", "/v2/beatmap/101/status", headers = preflight + ("Origin" to WEBSITE))
        step(
            "cors-preflight-other-origin",
            Who.NOBODY,
            "OPTIONS",
            "/v2/beatmap/101/status",
            headers =
                preflight + ("Origin" to OTHER_WEBSITE),
        )
        step(
            "cors-preflight-other-header",
            Who.NOBODY,
            "OPTIONS",
            "/v2/beatmap/101/status",
            headers = preflight + ("Origin" to WEBSITE) + ("Access-Control-Request-Headers" to "authorization"),
        )
        step("cors-request", Who.VIEWER, "GET", "/v2/profile/2/pairing", headers = mapOf("Origin" to WEBSITE))
        step("cors-request-anonymous", Who.NOBODY, "GET", "/v2/profile/2/pairing", headers = mapOf("Origin" to WEBSITE))
        step("cors-request-other-origin", Who.VIEWER, "GET", "/v2/profile/2/pairing", headers = mapOf("Origin" to OTHER_WEBSITE))
    }

    private fun changeInterests() {
        val token = plannerToken("planner-before-interests")
        step("interests", Who.VIEWER, "PUT", "/v2/profile/me/interests", json = """["mania","osu"]""")
        get("session-viewer-with-interests", Who.VIEWER, "/v2/session")
        planner("planner-since-interests", token)
        step("interests-cleared", Who.VIEWER, "PUT", "/v2/profile/me/interests", json = "[]")
        step("interests-unknown-gamemode", Who.VIEWER, "PUT", "/v2/profile/me/interests", json = """["catch"]""")
        step("interests-not-a-list", Who.VIEWER, "PUT", "/v2/profile/me/interests", json = """{"osu":true}""")
        step("interests-without-body", Who.VIEWER, "PUT", "/v2/profile/me/interests", contentType = "application/json")
        step("interests-of-developer", Who.DEVELOPER, "PUT", "/v2/profile/me/interests", json = """["taiko","taiko"]""")
        step("interests-of-editor", Who.EDITOR, "PUT", "/v2/profile/me/interests", json = """["fruits"]""")
    }

    private fun changeNotes() {
        val note = "/v2/beatmap/101/note"
        val token = plannerToken("planner-before-note")
        stepWhile("wait-for-note", Who.VIEWER, "/v2/planner/wait", "since=$token") {
            step("note", Who.EDITOR, "PATCH", note, text = "Needs a second look")
        }
        beatmap("beatmap-101-after-note", "101")
        events("events-101-after-note", "101")
        planner("planner-since-note", token)
        step("note-unchanged", Who.EDITOR, "PATCH", note, text = "Needs a second look")
        events("events-101-after-same-note", "101")
        step("note-too-long", Who.EDITOR, "PATCH", note, text = "a".repeat(2001))
        step("note-unknown-beatmap", Who.EDITOR, "PATCH", "/v2/beatmap/999/note", text = "Lost")
        step("note-as-json", Who.EDITOR, "PATCH", note, json = "\"Not text\"")
        step("note-unicode", Who.EDITOR, "PATCH", "/v2/beatmap/104/note", text = "Ünïcödé ✓ 日本語", contentType = "text/plain;charset=UTF-8")
        beatmap("beatmap-104-after-note", "104")
        step("note-cleared", Who.EDITOR, "PATCH", note, contentType = "text/plain")
        step("note-by-probation", Who.PROBATION, "PATCH", "/v2/beatmap/107/note", text = "Probie was here")
        beatmap("beatmap-101-after-clearing-note", "101")
        events("events-101-after-clearing-note", "101")
    }

    private fun changeNominators() {
        val token = plannerToken("planner-before-nominators")
        val rankedToken = rankedToken("ranked-before-nominators")

        fun nominator(
            name: String,
            who: Who,
            id: String,
            mode: String,
            query: String,
        ) = step(name, who, "PATCH", "/v2/beatmap/$id/$mode/nominator", query)

        nominator("nominator-joined", Who.EDITOR, "101", "osu", "old=0&new=12")
        nominator("nominator-unknown-user", Who.EDITOR, "101", "osu", "old=0&new=777")
        nominator("nominator-changed-first", Who.EDITOR, "101", "osu", "old=0&new=13")
        nominator("nominator-unknown-beatmap", Who.EDITOR, "999", "osu", "old=0&new=12")
        nominator("nominator-unknown-gamemode", Who.EDITOR, "101", "catch", "old=0&new=12")
        nominator("nominator-without-new", Who.EDITOR, "101", "osu", "old=0")
        nominator("nominator-mode-added", Who.EDITOR, "101", "taiko", "old=0&new=11")
        nominator("nominator-replaced", Who.EDITOR, "101", "taiko", "old=11&new=14")
        nominator("nominator-already-in-mode", Who.EDITOR, "101", "taiko", "old=0&new=14")
        nominator("nominator-left-mode-removed", Who.EDITOR, "101", "taiko", "old=14&new=0")
        nominator("nominator-left-by-probation", Who.PROBATION, "101", "osu", "old=12&new=0")
        nominator("nominator-same-open-spot", Who.EDITOR, "101", "osu", "old=0&new=0")
        nominator("nominator-of-three", Who.EDITOR, "202", "osu", "old=18&new=2")
        nominator("nominator-of-guessed", Who.EDITOR, "201", "mania", "old=15&new=19")
        nominator("nominator-in-front-of-missing", Who.EDITOR, "107", "mania", "old=0&new=19")
        beatmap("beatmap-101-after-nominators", "101")
        events("events-101-after-nominators", "101")
        beatmap("beatmap-201-after-nominator", "201")
        beatmap("beatmap-202-after-nominator", "202")
        beatmap("beatmap-107-after-nominator", "107")
        planner("planner-since-nominators", token)
        ranked("ranked-since-nominators", rankedToken)
    }

    private fun changeStatuses() {
        val token = plannerToken("planner-before-statuses")
        val rankedToken = rankedToken("ranked-before-statuses")

        fun status(
            name: String,
            who: Who,
            id: String,
            query: String?,
        ) = step(name, who, "PATCH", "/v2/beatmap/$id/status", query)

        status("status-qualified", Who.ADMIN, "102", "new=Qualified")
        status("status-unchanged", Who.ADMIN, "102", "new=Qualified")
        status("status-ranked", Who.ADMIN, "103", "new=Ranked")
        status("status-unranked", Who.ADMIN, "204", "new=Pending")
        status("status-unknown", Who.ADMIN, "102", "new=Approved")
        status("status-without-new", Who.ADMIN, "102", null)
        status("status-unknown-beatmap", Who.ADMIN, "999", "new=Pending")
        status("status-by-developer", Who.DEVELOPER, "301", "new=Pending")
        beatmap("beatmap-102-after-status", "102")
        beatmap("beatmap-103-after-status", "103")
        beatmap("beatmap-204-after-status", "204")
        events("events-103-after-status", "103")
        planner("planner-since-statuses", token)
        ranked("ranked-since-statuses", rankedToken)
    }

    private fun addBeatmaps() {
        val token = plannerToken("planner-before-adding")

        fun add(
            name: String,
            json: String,
        ) = step(name, Who.EDITOR, "POST", "/v2/beatmap/add", json = json)

        add("add", """{"osuId":"500","gamemodes":["osu","taiko"]}""")
        add("add-mapper-unknown", """{"osuId":"501","gamemodes":["mania"]}""")
        add("add-mapper-unknown-to-osu", """{"osuId":"503","gamemodes":["osu"]}""")
        add("add-unknown-to-osu", """{"osuId":"502","gamemodes":["osu"]}""")
        add("add-already-on-planner", """{"osuId":"101","gamemodes":["osu"]}""")
        add("add-not-a-number", """{"osuId":"abc","gamemodes":["osu"]}""")
        add("add-without-gamemodes", """{"osuId":"504","gamemodes":[]}""")
        add("add-unknown-gamemode", """{"osuId":"504","gamemodes":["catch"]}""")
        add("add-without-id", """{"gamemodes":["osu"]}""")
        add("add-not-json", "nope")
        beatmap("beatmap-500-added", "500")
        events("events-500-added", "500")
        beatmap("beatmap-501-added", "501")
        beatmap("beatmap-503-added", "503")
        planner("planner-since-adding", token)
    }

    private fun syncBeatmaps() {
        val token = plannerToken("planner-before-syncing")

        fun sync(
            name: String,
            id: String,
        ) = step(name, Who.EDITOR, "POST", "/v2/beatmap/$id/sync")

        sync("sync", "104")
        sync("sync-new-nominator", "105")
        sync("sync-ranked", "201")
        sync("sync-osu-unavailable", "106")
        sync("sync-unknown-to-osu", "301")
        sync("sync-unknown-beatmap", "999")
        events("events-104-after-sync", "104")
        events("events-105-after-sync", "105")
        events("events-301-after-sync", "301")
        planner("planner-since-syncing", token)
    }

    private fun deleteBeatmaps() {
        val token = plannerToken("planner-before-deleting")
        step("delete", Who.ADMIN, "DELETE", "/v2/beatmap/302")
        step("delete-in-progress", Who.ADMIN, "DELETE", "/v2/beatmap/105")
        step("delete-again", Who.ADMIN, "DELETE", "/v2/beatmap/302")
        beatmap("beatmap-302-deleted", "302")
        events("events-302-deleted", "302")
        planner("planner-since-deleting", token)
    }

    private fun admin() {
        val sync = "/v2/admin/sync"
        val finish = { jobs.finish() }
        get("sync-waiting", Who.ADMIN, "$sync/waiting")
        step("sync-users", Who.ADMIN, "POST", "$sync/users/ids", json = """["1","16","700"]""", afterwards = finish)
        step("sync-users-known", Who.ADMIN, "POST", "$sync/users/ids", "force=false", json = """["2"]""", afterwards = finish)
        step("sync-users-forced", Who.ADMIN, "POST", "$sync/users/ids", "force=true", json = "[1]", afterwards = finish)
        step("sync-users-without-body", Who.ADMIN, "POST", "$sync/users/ids", contentType = "application/json")
        get("session-viewer-after-sync", Who.VIEWER, "/v2/session")
        get("former-after-user-sync", Who.VIEWER, "/v2/planner/former")

        val token = plannerToken("planner-before-admin-syncs")
        step("sync-pending-some", Who.ADMIN, "POST", "$sync/beatmaps/pending", "status=Qualified,Nominated", afterwards = finish)
        step("sync-pending-not-pending", Who.ADMIN, "POST", "$sync/beatmaps/pending", "status=Qualified,Ranked,Graved")
        step("sync-pending-unknown-status", Who.ADMIN, "POST", "$sync/beatmaps/pending", "status=Other")
        step("sync-pending-all", Who.ADMIN, "POST", "$sync/beatmaps/pending", afterwards = finish)
        planner("planner-since-admin-syncs", token)
        step("sync-groups", Who.ADMIN, "POST", "$sync/users/groups", afterwards = finish)
        get("former-after-group-sync", Who.VIEWER, "/v2/planner/former")
        get("former-osu-after-group-sync", Who.VIEWER, "/v2/planner/former", "gamemode=osu")

        step("import-missing-too-few-days", Who.ADMIN, "POST", "$sync/beatmaps/missing", "days=0")
        step("import-missing-too-many-days", Who.ADMIN, "POST", "$sync/beatmaps/missing", "days=366")
        val release = block(jobs)
        step("import-missing", Who.ADMIN, "POST", "$sync/beatmaps/missing")
        step("import-missing-already-searching", Who.ADMIN, "POST", "$sync/beatmaps/missing", "days=7")
        step("sync-waiting-while-searching", Who.ADMIN, "GET", "$sync/waiting") {
            release.countDown()
            jobs.finish()
        }
        beatmap("beatmap-900-imported", "900")
        events("events-900-imported", "900")
        step("weekly-summary", Who.ADMIN, "POST", "/v2/admin/weekly-summary/preview")
    }

    private fun developer() {
        val developer = "/v2/developer"
        get("export", Who.DEVELOPER, "$developer/export")
        get("import-status-before", Who.DEVELOPER, "$developer/import")
        val export = gzip(importFile("ranked-export.json"))

        fun import(
            name: String,
            query: String?,
            bytes: ByteArray,
            recorded: JsonNode,
            afterwards: () -> Unit = {},
        ) = step(
            name,
            Who.DEVELOPER,
            "POST",
            "$developer/import",
            query,
            bytes = bytes,
            recordedBody = recorded,
            contentType = "application/gzip",
            afterwards = afterwards,
        )

        import("import-check", null, export, gzippedFile("ranked-export.json"))
        import("import-check-explicitly", "dryRun=true", export, gzippedFile("ranked-export.json"))
        step("import-not-gzipped", Who.DEVELOPER, "POST", "$developer/import", text = "Not an export")
        import("import-other-version", null, gzip("""{"version":9}""".toByteArray()), gzippedText("""{"version":9}"""))
        import("import-not-an-export", null, gzip("[1,2]".toByteArray()), gzippedText("[1,2]"))
        import("import-without-version", null, gzip("""{"beatmaps":[]}""".toByteArray()), gzippedText("""{"beatmaps":[]}"""))

        val rankedToken = rankedToken("ranked-before-import")
        val importing = block(transfer)
        import("import-start", "dryRun=false", export, gzippedFile("ranked-export.json"))
        get("import-status-running", Who.DEVELOPER, "$developer/import")
        import("import-while-running", "dryRun=false", export, gzippedFile("ranked-export.json")) {
            importing.countDown()
            transfer.finish()
        }
        get("import-status-done", Who.DEVELOPER, "$developer/import")
        beatmap("beatmap-205-imported", "205")
        events("events-205-imported", "205")
        ranked("ranked-since-import", rankedToken)
        get("former-after-import", Who.VIEWER, "/v2/planner/former")

        get("history-status", Who.DEVELOPER, "$developer/history")
        val starting = block(history)
        step("history-start", Who.DEVELOPER, "POST", "$developer/history/start")
        step("history-start-again", Who.DEVELOPER, "POST", "$developer/history/start")
        step("history-modes-while-running", Who.DEVELOPER, "POST", "$developer/history/modes")
        get("history-status-running", Who.DEVELOPER, "$developer/history")
        step("history-stop", Who.DEVELOPER, "POST", "$developer/history/stop") {
            starting.countDown()
            history.finish()
        }
        get("history-status-stopped", Who.DEVELOPER, "$developer/history")

        val guessing = block(history)
        step("history-modes", Who.DEVELOPER, "POST", "$developer/history/modes") {
            guessing.countDown()
            history.finish()
        }
        get("history-status-after-modes", Who.DEVELOPER, "$developer/history")
        beatmap("beatmap-201-after-modes", "201")
        get("former-after-modes", Who.VIEWER, "/v2/planner/former")
    }

    private fun logins() {
        val start = step("login-start", Who.NOBODY, "GET", "/oauth2/authorization/osu", "returnTo=/beatmaps")
        val callback =
            ContractOsu.whileLoggingIn("2") {
                step(
                    "login-callback",
                    Who.NOBODY,
                    "GET",
                    "/login/oauth2/code/osu",
                    "code=code&state=${stateOf(start)}",
                    login = "browser-of-step-${"%03d".format(recorder.lastStep())}" to Login(sessionOf(start)!!, ""),
                    csrf = null,
                )
            }
        val browser = Login(sessionOf(callback) ?: sessionOf(start)!!, "")
        step("login-session", Who.NOBODY, "GET", "/v2/session", login = "browser-of-step-${"%03d".format(recorder.lastStep())}" to browser)

        val outside = step("login-start-elsewhere", Who.NOBODY, "GET", "/oauth2/authorization/osu", "returnTo=//elsewhere.example")
        ContractOsu.whileLoggingIn("3") {
            step(
                "login-callback-elsewhere",
                Who.NOBODY,
                "GET",
                "/login/oauth2/code/osu",
                "code=code&state=${stateOf(outside)}",
                login = "browser-of-step-${"%03d".format(recorder.lastStep())}" to Login(sessionOf(outside)!!, ""),
                csrf = null,
            )
        }
        val denied = step("login-start-without-return", Who.NOBODY, "GET", "/oauth2/authorization/osu")
        step(
            "login-denied",
            Who.NOBODY,
            "GET",
            "/login/oauth2/code/osu",
            "error=access_denied&state=${stateOf(denied)}",
            login = "browser-of-step-${"%03d".format(recorder.lastStep())}" to Login(sessionOf(denied)!!, ""),
            csrf = null,
        )

        // Another browser of the viewer, so the others stay logged in
        val other = "VIEWER-other-browser" to logIn(Who.VIEWER.osuId!!)
        step("logout", Who.VIEWER, "POST", "/v2/logout", login = other)
        step("session-after-logout", Who.VIEWER, "GET", "/v2/session", login = other, csrf = null)
        step("logout-anonymous", Who.NOBODY, "POST", "/v2/logout")
    }

    private fun finalState() {
        planner("planner-final")
        ranked("ranked-final")
        val table = "/v2/beatmap/find/table"
        listOf("PENDING", "RANKED", "GRAVEYARD").forEach {
            get("table-${it.lowercase()}-final", Who.VIEWER, table, "page=$it&pageNumber=1&pageLimit=FIFTY")
        }
        get("former-final", Who.VIEWER, "/v2/planner/former")
    }
}

/** Sends the token of the session along with a change */
private const val SESSION_CSRF = "<session>"
