package nl.greaper.bnplanner.contract

import tools.jackson.databind.JsonNode
import tools.jackson.databind.node.ArrayNode
import tools.jackson.databind.node.JsonNodeFactory
import tools.jackson.databind.node.ObjectNode
import java.io.ByteArrayInputStream
import java.io.File
import java.time.Instant
import java.time.LocalDate
import java.time.OffsetDateTime
import java.time.ZoneOffset
import java.util.zip.GZIPInputStream

/** A request as sent to the backend */
data class ContractRequest(
    val method: String,
    val path: String,
    val query: String? = null,
    /** Sent as they are, recorded with placeholders where they differ every run */
    val headers: Map<String, String> = emptyMap(),
    val body: ByteArray? = null,
    /** How the body is recorded, when not as the text it is */
    val recordedBody: JsonNode? = null,
) {
    val uri: String get() = path + query?.let { "?$it" }.orEmpty()
}

/** An answer of the backend */
class ContractAnswer(
    val status: Int,
    val headers: Map<String, List<String>>,
    val body: ByteArray,
) {
    fun header(name: String): String? =
        headers.entries
            .firstOrNull { it.key.equals(name, true) }
            ?.value
            ?.firstOrNull()

    fun headers(name: String): List<String> =
        headers.entries
            .firstOrNull { it.key.equals(name, true) }
            ?.value
            .orEmpty()

    val text: String get() = body.decodeToString()

    fun json(): JsonNode = ContractFiles.json.readTree(body)
}

/**
 * Turns steps into the recorded JSON, with placeholders for what differs every run, and writes or checks the files of
 * contract/recorded. See contract/README.md for the format.
 */
class ContractRecorder(
    /** The address of the backend and of the fake osu!, which have a random port */
    private val plannerUrl: String,
    private val osuUrl: String,
) {
    private val nodes = JsonNodeFactory.instance
    private val start: Instant = Instant.now()
    private val steps = sortedMapOf<Int, Pair<String, ObjectNode>>()
    private var last = 0

    /** Tokens of the feeds, by the step that answered them first */
    private val tokens = mutableMapOf<String, Int>()

    /** The state of logging in, by the step that answered it */
    private val states = mutableMapOf<String, Int>()

    fun next(): Int = ++last

    /** The number of the step recorded last */
    fun lastStep(): Int = last

    private fun number(step: Int) = "%03d".format(step)

    /** The token answered by a step, for a request of a later one */
    fun tokenOf(answer: ContractAnswer): String = answer.json().get("token").stringValue()

    fun record(
        step: Int,
        name: String,
        who: String,
        request: ContractRequest,
        answer: ContractAnswer,
        osuRequests: List<String>,
        discord: List<JsonNode>,
        answerAfterStep: Int? = null,
    ) {
        val recorded = nodes.objectNode()
        recorded.put("step", step)
        recorded.put("name", name)
        recorded.put("as", who)
        recorded.set("request", requestNode(request))
        answerAfterStep?.let { recorded.put("answerAfterStep", it) }
        recorded.set("response", responseNode(step, request, answer))
        recorded.set("osuRequests", nodes.arrayNode().apply { osuRequests.forEach { add(sanitize(it)) } })
        recorded.set("discord", nodes.arrayNode().apply { discord.forEach { add(sanitize(it, step)) } })
        steps[step] = name to recorded
    }

    private fun requestNode(request: ContractRequest): ObjectNode {
        val node = nodes.objectNode()
        node.put("method", request.method)
        node.put("path", request.path)
        request.query?.let { node.put("query", sanitizeRequest(it)) }
        node.set("headers", nodes.objectNode().apply { request.headers.toSortedMap().forEach { (name, value) -> put(name, value) } })
        when {
            request.recordedBody != null -> {
                node.set("body", request.recordedBody)
            }

            request.body == null -> {}

            request.headers["Content-Type"]?.contains("json") == true -> {
                node.set("body", parseOrText(request.body))
            }

            else -> {
                node.put("body", request.body.decodeToString())
            }
        }
        return node
    }

    private fun parseOrText(bytes: ByteArray): JsonNode =
        runCatching { ContractFiles.json.readTree(bytes) }.getOrNull()?.takeIf { !it.isMissingNode }
            ?: nodes.stringNode(bytes.decodeToString())

    private fun sanitizeRequest(text: String): String {
        var sanitized = text
        // The longest first, a token can start with another one
        tokens.entries.sortedByDescending { it.key.length }.forEach { (token, step) ->
            sanitized = sanitized.replace(token, "<token:${number(step)}>")
        }
        states.forEach { (state, step) -> sanitized = sanitized.replace(state, "<state:${number(step)}>") }
        return sanitize(sanitized)
    }

    private fun responseNode(
        step: Int,
        request: ContractRequest,
        answer: ContractAnswer,
    ): ObjectNode {
        val node = nodes.objectNode()
        node.put("status", answer.status)
        val contentType = answer.header("Content-Type")
        if (contentType == null) node.putNull("contentType") else node.put("contentType", contentType)

        val headers = nodes.objectNode()
        RECORDED_HEADERS.forEach { name ->
            val values = answer.headers(name)
            when {
                values.isEmpty() -> {}

                name == "Set-Cookie" -> {
                    headers.set(name, nodes.arrayNode().apply { values.forEach { add(sanitizeCookie(it)) } })
                }

                name == "Location" -> {
                    headers.put(name, sanitizeLocation(step, values.single()))
                }

                else -> {
                    headers.put(name, sanitize(values.joinToString(", ")))
                }
            }
        }
        node.set("headers", headers)

        when {
            answer.body.isEmpty() -> {
                node.put("body", "")
            }

            contentType?.startsWith("application/gzip") == true -> {
                node.put("bodyEncoding", "gzip")
                val unzipped = GZIPInputStream(ByteArrayInputStream(answer.body)).readBytes()
                node.set("body", canonical(request.path, sanitize(ContractFiles.json.readTree(unzipped), step)))
            }

            contentType?.contains("json") == true -> {
                node.set("body", canonical(request.path, sanitize(parseOrText(answer.body), step)))
            }

            else -> {
                node.put("body", sanitize(answer.text))
            }
        }
        return node
    }

    private fun sanitizeCookie(cookie: String): String = cookie.replace(Regex("^([^=]+)=([^;]+)"), "$1=<session>")

    /** Where logging in goes to, its state is registered for the callback of a later step */
    private fun sanitizeLocation(
        step: Int,
        location: String,
    ): String {
        Regex("[?&]state=([^&]+)")
            .find(location)
            ?.groupValues
            ?.get(1)
            ?.let { states.putIfAbsent(it, step) }
        // Random for every login (PKCE)
        var sanitized = location.replace(Regex("([?&]code_challenge=)[^&]+"), "$1<code-challenge>")
        states.forEach { (state, at) -> sanitized = sanitized.replace(state, "<state:${number(at)}>") }
        return sanitize(sanitized)
    }

    /** Placeholders for times of this run, the random ports, today and the feed tokens */
    private fun sanitize(
        node: JsonNode,
        step: Int,
    ): JsonNode =
        when {
            node.isObject -> {
                val result = nodes.objectNode()
                node.properties().forEach { (name, value) ->
                    result.set(
                        name,
                        when {
                            name == "token" && value.isString -> nodes.stringNode(placeholderOfToken(value.stringValue(), step))
                            name == "csrfToken" && value.isString -> nodes.stringNode("<csrf>")
                            else -> sanitize(value, step)
                        },
                    )
                }
                result
            }

            node.isArray -> {
                nodes.arrayNode().apply { node.values().forEach { add(sanitize(it, step)) } }
            }

            node.isString -> {
                nodes.stringNode(sanitize(node.stringValue()))
            }

            node.isIntegralNumber && isNowInSeconds(node.longValue()) -> {
                nodes.stringNode("<now:seconds>")
            }

            else -> {
                node
            }
        }

    private fun placeholderOfToken(
        token: String,
        step: Int,
    ): String {
        val first = tokens.getOrPut(token) { step }
        return if (first == step) "<token>" else "<token:${number(first)}>"
    }

    private fun isNowInSeconds(value: Long) = value in (start.epochSecond - WINDOW_SECONDS)..(Instant.now().epochSecond + WINDOW_SECONDS)

    private fun sanitize(text: String): String {
        if (DATE_TIME.matches(text)) {
            val instant = runCatching { Instant.parse(text) }.recoverCatching { OffsetDateTime.parse(text).toInstant() }.getOrNull()
            if (instant != null && isNowInSeconds(instant.epochSecond)) {
                return "<now>"
            }
        }
        val today = LocalDate.now(ZoneOffset.UTC)
        return text
            .replace(plannerUrl, "<planner>")
            .replace(osuUrl, "<osu>")
            .replace(today.toString(), "<today>")
            .replace(today.minusDays(30).toString(), "<today-30>")
    }

    /** Arrays whose order means nothing are sorted, so another backend only has to give the same elements */
    private fun canonical(
        path: String,
        body: JsonNode,
    ): JsonNode {
        if (body !is ObjectNode) {
            return body
        }

        fun sort(
            name: String,
            key: (JsonNode) -> String,
        ) {
            (body.get(name) as? ArrayNode)?.let { array ->
                body.set(name, nodes.arrayNode().apply { array.values().sortedBy(key).forEach { add(it) } })
            }
        }

        val isDelta = body.get("isComplete")?.booleanValue() == false
        when (path) {
            "/v2/planner", "/v2/planner/wait" -> {
                sort("users") { it.get("osuId").stringValue() }
                sort("removed") { it.stringValue() }
                if (isDelta) sort("beatmaps") { it.get("id").stringValue() }
            }

            "/v2/planner/ranked" -> {
                sort("removed") { it.stringValue() }
                if (isDelta) sort("beatmaps") { it.get("i").stringValue() }
            }

            "/v2/developer/export" -> {
                sort("users") { it.get("osuId").stringValue() }
                sort("roleHistory") { ContractFiles.compact.writeValueAsString(it) }
            }
        }
        return body
    }

    /** Writes the files when recording, otherwise tells how the backend differs from them */
    fun finish(): List<String> {
        val directory = ContractFiles.recorded
        val names = steps.map { (step, value) -> "${number(step)}-${value.first}.json" }
        check(names.size == names.toSet().size) { "Two steps have the same number" }

        if (ContractFiles.isRecording) {
            directory.mkdirs()
            directory.listFiles { file -> file.name.endsWith(".json") }!!.forEach { it.delete() }
            steps.forEach { (step, value) ->
                val text = ContractFiles.json.writeValueAsString(value.second).replace("\r\n", "\n") + "\n"
                File(directory, "${number(step)}-${value.first}.json").writeText(text)
            }
            return emptyList()
        }

        val existing =
            directory
                .listFiles { file -> file.name.endsWith(".json") }
                .orEmpty()
                .map { it.name }
                .toSet()
        val problems = mutableListOf<String>()
        (existing - names.toSet()).sorted().forEach { problems += "$it: recorded, but not a step anymore" }
        steps.forEach { (step, value) ->
            val name = "${number(step)}-${value.first}.json"
            if (name !in existing) {
                problems += "$name: a step that is not recorded"
            } else {
                findDifference(ContractFiles.json.readTree(File(directory, name)), value.second)?.let { problems += "$name $it" }
            }
        }
        return problems
    }

    companion object {
        /** A time this long before the start or after now is not one of this run */
        private const val WINDOW_SECONDS = 300L

        private val DATE_TIME = Regex("""\d{4}-\d{2}-\d{2}T[0-9:.]+(Z|[+-]\d{2}:\d{2})""")

        val RECORDED_HEADERS =
            listOf(
                "Location",
                "Set-Cookie",
                "Content-Disposition",
                "Access-Control-Allow-Origin",
                "Access-Control-Allow-Methods",
                "Access-Control-Allow-Headers",
                "Access-Control-Allow-Credentials",
                "Cache-Control",
                "X-Content-Type-Options",
                "X-Frame-Options",
            )
    }
}
