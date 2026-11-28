package nl.greaper.bnplanner.contract

import com.mongodb.client.MongoDatabase
import nl.greaper.bnplanner.support.FakeOsu
import org.bson.Document
import tools.jackson.databind.JsonNode
import tools.jackson.databind.SerializationFeature
import tools.jackson.databind.json.JsonMapper
import java.io.File
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneOffset
import java.time.temporal.ChronoUnit

/** The recorded answers of the backend in contract/ at the root of the repository, see contract/README.md */
object ContractFiles {
    val root: File =
        generateSequence(File("").absoluteFile) { it.parentFile }
            .map { File(it, "contract") }
            .firstOrNull { File(it, "seed").isDirectory }
            ?: error("contract/seed not found above ${File("").absolutePath}")

    val recorded: File get() = File(root, "recorded")

    /** Pretty, for the files people read */
    val json: JsonMapper = JsonMapper.builder().enable(SerializationFeature.INDENT_OUTPUT).build()

    /** Compact, for what is sent */
    val compact: JsonMapper = JsonMapper.builder().build()

    /** Recording only happens when asked for, otherwise the recorded files are checked */
    val isRecording: Boolean get() = System.getenv("RECORD_CONTRACT") in setOf("1", "true")
}

/** contract/seed: one file per collection, an array of documents in MongoDB Extended JSON */
object ContractSeed {
    fun load(database: MongoDatabase) {
        val files = File(ContractFiles.root, "seed").listFiles { file -> file.name.endsWith(".json") }!!.sortedBy { it.name }

        files.forEach { file ->
            val documents = Document.parse("""{"documents":${file.readText()}}""").getList("documents", Document::class.java)
            if (documents.isNotEmpty()) {
                database.getCollection(file.nameWithoutExtension).insertMany(documents)
            }
        }
    }
}

/**
 * contract/osu: the answers of the fake osu!, by request line. login.json is only served while someone logs in, the others always.
 *
 * In the request lines and bodies, <now> is the moment they are loaded and <today-30> the day 30 days before today (UTC). A request
 * line is matched both as written and with its brackets percent-encoded, as osu!'s clients send either.
 */
object ContractOsu {
    data class Answer(
        val request: String,
        val status: Int,
        val body: String,
    )

    const val LOGIN = "login.json"

    fun read(
        name: String,
        variables: Map<String, String> = emptyMap(),
    ): List<Answer> {
        val root = ContractFiles.json.readTree(File(ContractFiles.root, "osu/$name"))

        return root.properties().filter { !it.key.startsWith("#") }.map { (request, answer) ->
            val body = answer.get("body").let { if (it.isString) it.stringValue() else ContractFiles.compact.writeValueAsString(it) }
            Answer(resolve(request, variables), answer.get("status")?.intValue() ?: 200, resolve(body, variables))
        }
    }

    private fun resolve(
        text: String,
        variables: Map<String, String>,
    ): String {
        val now = Instant.now().truncatedTo(ChronoUnit.SECONDS).toString()
        val today = LocalDate.now(ZoneOffset.UTC)
        var resolved = text.replace("<now>", now).replace("<today-30>", today.minusDays(30).toString())
        variables.forEach { (name, value) -> resolved = resolved.replace("{$name}", value) }
        return resolved
    }

    /** Every answer except those of logging in */
    fun serveAll() {
        val files = File(ContractFiles.root, "osu").listFiles { file -> file.name.endsWith(".json") && file.name != LOGIN }!!
        files.sortedBy { it.name }.flatMap { read(it.name) }.forEach { answer ->
            setOf(answer.request, answer.request.replace("[", "%5B").replace("]", "%5D")).forEach {
                FakeOsu.respond(it, answer.body, answer.status)
            }
        }
    }

    /** Answers like osu! does to someone logging in, only while performing the block */
    fun <T> whileLoggingIn(
        osuId: String,
        block: () -> T,
    ): T {
        val answers =
            read(LOGIN, mapOf("osuId" to osuId)).map {
                when (it.status) {
                    200 -> it.request to it.body
                    503 -> it.request to "unavailable"
                    else -> error("Only 200 and 503 can be answered while logging in, not ${it.status}")
                }
            }
        return FakeOsu.temporarily(*answers.toTypedArray()) { block() }
    }
}

/** What differs between two JSON values, null when they are the same */
fun findDifference(
    expected: JsonNode?,
    actual: JsonNode?,
    path: String = "",
): String? {
    if (expected == actual) {
        return null
    }
    if (expected != null && actual != null && expected.isObject && actual.isObject) {
        (expected.propertyNames() + actual.propertyNames()).toSet().forEach { name ->
            findDifference(expected.get(name), actual.get(name), "$path.$name")?.let { return it }
        }
    }
    if (expected != null && actual != null && expected.isArray && actual.isArray && expected.size() == actual.size()) {
        (0 until expected.size()).forEach { index ->
            findDifference(expected.get(index), actual.get(index), "$path[$index]")?.let { return it }
        }
    }

    fun show(node: JsonNode?) = node?.let { ContractFiles.compact.writeValueAsString(it).take(300) } ?: "(missing)"
    return "${path.ifEmpty { "(root)" }}: recorded ${show(expected)}, but got ${show(actual)}"
}
