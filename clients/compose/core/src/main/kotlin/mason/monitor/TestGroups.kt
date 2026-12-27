// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import kotlin.math.roundToLong

/**
 * The "Test groups" section of the project settings (docs/test-groups.md; a port of the Swift
 * `TestGroups`): the groups the daemon reports, the draft the owner edits, the rules it must meet
 * and the one change that saves it. Pure.
 */
data class TestGroups(
    /** Shortest border first, the one without a border last. Empty: the project has no groups. */
    val groups: List<Group> = emptyList(),
    val suites: Map<String, List<SuiteTime>> = emptyMap(),
    val unmeasured: Int = 0,
    /** Keys the project file holds (`test_groups.<name>.<key>`): what removing a group unsets. */
    val written: List<String> = emptyList(),
    /** False for a client that is not the owner. */
    val owner: Boolean = true,
    /** A paired device: what a failure does cannot be changed from it. */
    val paired: Boolean = false,
) {
    data class Group(
        val name: String,
        /** The border in milliseconds; null for the group of everything longer. */
        val upToMs: Long?,
        val develop: Boolean,
        val testing: Boolean,
        val landing: Boolean = false,
        val nightly: Boolean = true,
        /** A failing test only warns; false stops work. */
        val warnOnly: Boolean = false,
    )

    data class SuiteTime(val suite: String, val tests: Int, val wallMs: Long)

    fun tests(name: String): Int = suites[name].orEmpty().sumOf { it.tests }
    fun wallMs(name: String): Long = suites[name].orEmpty().sumOf { it.wallMs }

    fun summaryText(name: String): String {
        val n = tests(name)
        if (n == 0) return "No tests"
        return "$n test${if (n == 1) "" else "s"}, about ${Format.duration(wallMs(name))} to run"
    }

    val unmeasuredText: String
        get() = "$unmeasured test${if (unmeasured == 1) "" else "s"} with no time yet. They run in Testing, Landing and Nightly."

    companion object {
        const val NO_GROUPS = "No groups: all tests run in every step."
        const val NIGHTLY_REASON = "Nightly runs every group, so every test runs at least once a night."
        const val NO_LANDING = "No group has Landing ticked, so landing runs tests of every group that a batch's changes select."
        const val CHANGED_AT_LANDING = "Landing also runs tests a batch adds or edits, whatever their group. It skips tests that already passed and that no other change can affect."
        const val OWNER_ONLY = "Only the owner can change test groups."
        const val LOCAL_ONLY = "What a failure does can only be changed from a monitor on the daemon's own Mac."
        const val OFF_DRAFT = "Groups will be turned off when you save: all tests run in every step."
        const val COUNTS = "The test counts are for the saved groups."
        const val UNSUPPORTED = "This daemon does not report test groups."

        fun suiteText(s: SuiteTime) = "${s.suite}: ${s.tests} test${if (s.tests == 1) "" else "s"}, about ${Format.duration(s.wallMs)}"

        /** A border in seconds as written: "1", "0.5". */
        fun seconds(ms: Long): String =
            if (ms % 1000 == 0L) "${ms / 1000}" else java.math.BigDecimal.valueOf(ms, 3).stripTrailingZeros().toPlainString()

        /** "under 1 s", "1 to 20 s", "over 20 s". */
        fun range(lower: Long?, upper: Long?): String = when {
            lower == null && upper == null -> "all tests"
            lower == null -> "under ${seconds(upper!!)} s"
            upper == null -> "over ${seconds(lower)} s"
            else -> "${seconds(lower)} to ${seconds(upper)} s"
        }

        /** From the settings answer; null when the daemon does not report test groups at all. */
        @Suppress("UNCHECKED_CAST")
        fun parse(v: Map<String, Any?>): TestGroups? {
            if (!v.containsKey("test_groups")) return null
            val t = v["test_groups"] as? Map<String, Any?>
            val groups = (t?.get("groups") as? List<Map<String, Any?>>).orEmpty().map { g ->
                val steps = (g["steps"] as? List<Any?>).orEmpty()
                Group(
                    name = g["name"] as? String ?: "?",
                    upToMs = (g["up_to_s"] as? Number)?.let { (it.toDouble() * 1000).roundToLong() },
                    develop = "develop" in steps, testing = "testing" in steps,
                    landing = "landing" in steps, nightly = "nightly" in steps,
                    warnOnly = g["on_red"] == "warn",
                )
            }
            val summary = t?.get("summary") as? Map<String, Any?>
            val suites = (summary?.get("times") as? List<Map<String, Any?>>).orEmpty()
                .groupBy({ it["group"] as? String ?: "?" }) {
                    SuiteTime(it["suite"] as? String ?: "?", (it["tests"] as? Number)?.toInt() ?: 0, (it["wall_ms"] as? Number)?.toLong() ?: 0)
                }
            val catalogue = v["catalogue"] as? Map<String, Any?>
            val caller = catalogue?.get("caller") as? Map<String, Any?>
            val written = (catalogue?.get("sections") as? List<Map<String, Any?>>).orEmpty()
                .flatMap { (it["entries"] as? List<Map<String, Any?>>).orEmpty() }
                .filter { it["written"] != null }
                .mapNotNull { it["key"] as? String }
                .filter { it.startsWith("test_groups.") }
            return TestGroups(
                groups, suites, (summary?.get("unmeasured") as? Number)?.toInt() ?: 0, written,
                owner = caller?.get("owner") as? Boolean ?: true,
                paired = caller?.get("paired") as? Boolean ?: false,
            )
        }
    }
}

data class TestGroupsDraft(val rows: List<Row> = emptyList()) {
    /** [upTo] is seconds as typed; not used on the last row, which takes everything longer. */
    data class Row(
        val id: Int,
        val name: String,
        val upTo: String,
        val develop: Boolean,
        val testing: Boolean,
        val warnOnly: Boolean,
        val landing: Boolean = false,
    )

    enum class Field { NAME, BORDER }

    /** The line under the cards on what landing runs: the groups filter it only when one names it. */
    val landingText: String get() = if (rows.any { it.landing }) TestGroups.CHANGED_AT_LANDING else TestGroups.NO_LANDING

    fun isLast(id: Int) = rows.lastOrNull()?.id == id

    fun update(id: Int, change: (Row) -> Row) = TestGroupsDraft(rows.map { if (it.id == id) change(it) else it })

    /** A row's border in ms; null on the last row or when it does not read. */
    private fun border(i: Int): Long? = if (i == rows.lastIndex) null else ms(rows[i].upTo)

    fun rangeText(id: Int): String {
        val i = rows.indexOfFirst { it.id == id }
        if (i < 0) return ""
        val lower = if (i == 0) null else border(i - 1)
        val upper = border(i)
        val backwards = lower != null && upper != null && upper <= lower
        if ((i > 0 && lower == null) || (i < rows.lastIndex && upper == null) || backwards) return "range not set"
        return TestGroups.range(lower, upper)
    }

    /** Why a field breaks a rule of the settings, or null. */
    fun error(id: Int, field: Field): String? {
        val i = rows.indexOfFirst { it.id == id }
        if (i < 0) return null
        val r = rows[i]
        when (field) {
            Field.NAME -> {
                if (r.name.isEmpty()) return "Give the group a name."
                if (!r.name.all { it in 'a'..'z' || it in '0'..'9' || it == '-' || it == '_' }) return "Use lowercase letters, digits, - and _."
                if (rows.any { it.id != id && it.name == r.name }) return "Another group has this name."
            }
            Field.BORDER -> {
                if (i == rows.lastIndex) return null
                val v = ms(r.upTo) ?: return "Enter a number of seconds."
                if (v <= 0) return "Must be above 0."
                val before = if (i > 0) border(i - 1) else null
                if (before != null && v <= before) return "Must be more than ${TestGroups.seconds(before)} s, where the group before ends."
            }
        }
        return null
    }

    val isValid: Boolean get() = rows.all { error(it.id, Field.NAME) == null && error(it.id, Field.BORDER) == null }

    private val nextId: Int get() = (rows.maxOfOrNull { it.id } ?: -1) + 1

    private fun freeName(base: String): String {
        if (rows.none { it.name == base }) return base
        var n = 2
        while (rows.any { it.name == "$base-$n" }) n++
        return "$base-$n"
    }

    /** A new group just below the longest one; with none, one group of all tests. */
    fun add(): TestGroupsDraft {
        if (rows.isEmpty()) return TestGroupsDraft(listOf(Row(0, "tests", "", develop = true, testing = true, warnOnly = false)))
        val before = if (rows.size > 1) ms(rows[rows.size - 2].upTo) ?: 0 else 0
        val upTo = if (before > 0) before * 2 else 1000
        val row = Row(nextId, freeName("group"), TestGroups.seconds(upTo), develop = false, testing = true, warnOnly = false, landing = rows.any { it.landing })
        return TestGroupsDraft(rows.dropLast(1) + row + rows.last())
    }

    /** Remove a group: its range goes to a neighbour. */
    fun remove(id: Int): TestGroupsDraft {
        val left = rows.filter { it.id != id }
        return TestGroupsDraft(left.mapIndexed { i, r -> if (i == left.lastIndex) r.copy(upTo = "") else r })
    }

    private fun groups(): List<TestGroups.Group> = rows.mapIndexed { i, r ->
        TestGroups.Group(r.name, border(i), r.develop, r.testing, r.landing, warnOnly = r.warnOnly)
    }

    /** The keys of one atomic `set` that make the saved groups those of the draft (null unsets). */
    fun changes(saved: TestGroups): Map<String, Any?> {
        val set = sortedMapOf<String, Any?>()
        val mine = groups()
        fun seconds(ms: Long): Any = if (ms % 1000 == 0L) ms / 1000 else ms / 1000.0
        fun steps(g: TestGroups.Group) = listOfNotNull("develop".takeIf { g.develop }, "testing".takeIf { g.testing }, "landing".takeIf { g.landing }, "nightly")
        for (old in saved.groups) {
            if (mine.any { it.name == old.name }) continue
            val prefix = "test_groups.${old.name}."
            val keys = saved.written.filter { it.startsWith(prefix) }.ifEmpty {
                listOfNotNull("${prefix}steps", "${prefix}up_to_s".takeIf { old.upToMs != null }, "${prefix}on_red".takeIf { old.warnOnly })
            }
            keys.forEach { set[it] = null }
        }
        for (g in mine) {
            val prefix = "test_groups.${g.name}."
            val old = saved.groups.firstOrNull { it.name == g.name }
            if (g.upToMs != null) {
                if (old?.upToMs != g.upToMs) set["${prefix}up_to_s"] = seconds(g.upToMs)
            } else if (old?.upToMs != null) {
                set["${prefix}up_to_s"] = null
            }
            if (old == null || steps(old) != steps(g)) set["${prefix}steps"] = steps(g)
            if ((old?.warnOnly ?: false) != g.warnOnly) set["${prefix}on_red"] = if (g.warnOnly) "warn" else "red"
        }
        return set
    }

    fun isDirty(saved: TestGroups) = changes(saved).isNotEmpty()

    /** True when the draft lets a range of run times only warn that did not before. */
    fun warnsMore(saved: TestGroups): Boolean {
        fun ranges(gs: List<TestGroups.Group>): List<Pair<Long, Long>> {
            var lower = 0L
            return gs.mapNotNull { g ->
                val upper = g.upToMs ?: Long.MAX_VALUE
                val r = if (g.warnOnly && upper > lower) lower to upper else null
                lower = upper
                r
            }
        }
        // Adjacent ranges joined, so a range split in two is not "more".
        val covered = mutableListOf<Pair<Long, Long>>()
        for (r in ranges(saved.groups)) {
            val last = covered.lastOrNull()
            if (last != null && r.first <= last.second) covered[covered.lastIndex] = last.first to maxOf(last.second, r.second)
            else covered += r
        }
        return ranges(groups()).any { r -> covered.none { it.first <= r.first && r.second <= it.second } }
    }

    /** What saving means, when it must be confirmed; null when it need not be. */
    fun confirmation(saved: TestGroups): String? = when {
        warnsMore(saved) -> WARN_MORE
        changes(saved).keys.any { it.endsWith(".on_red") } -> ON_RED
        else -> null
    }

    fun payload(saved: TestGroups, confirm: Boolean): String =
        Codec.body(if (confirm) mapOf("confirm" to true, "set" to changes(saved)) else mapOf("set" to changes(saved)))

    companion object {
        const val WARN_MORE = "More tests will only warn. A failing test in those groups no longer stops work: no task is sent back, no landing is held and no urgent fix is filed. It only shows as a yellow warning. A build error or a crash still stops work."
        const val ON_RED = "This changes what a failing test does in one or more groups: whether it stops work or only warns."

        fun of(t: TestGroups) = TestGroupsDraft(t.groups.mapIndexed { i, g ->
            Row(i, g.name, g.upToMs?.let(TestGroups::seconds).orEmpty(), g.develop, g.testing, g.warnOnly, g.landing)
        })

        /** The document's three groups. [warnSlow] false on a device that cannot set what a failure does. */
        fun preset(warnSlow: Boolean = true) = TestGroupsDraft(
            listOf(
                Row(0, "fast", "1", develop = true, testing = true, warnOnly = false, landing = true),
                Row(1, "medium", "20", develop = false, testing = true, warnOnly = false, landing = true),
                Row(2, "slow", "", develop = false, testing = false, warnOnly = warnSlow),
            ),
        )

        fun ms(text: String): Long? {
            val v = text.trim().replace(',', '.').toDoubleOrNull() ?: return null
            return if (v.isFinite() && v >= 0 && v < 1_000_000_000) (v * 1000).roundToLong() else null
        }
    }
}
