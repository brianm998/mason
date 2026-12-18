// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/**
 * Task #2835: no view hard-codes a font size. Text uses the theme's styles, which follow the tokens and the
 * text zoom; only the theme files build a style from a number.
 */
class FontSizeGuardTest {
    private val literal = Regex("""(?<![\w.)])\d+(\.\d+)?f?\.sp\b|fontSize\s*=\s*\d""")

    /** "file:line: text" for each line of [source] with a literal font size. */
    private fun findings(source: String, file: String): List<String> =
        source.lines().mapIndexedNotNull { i, line -> if (literal.containsMatchIn(line)) "$file:${i + 1}: ${line.trim()}" else null }

    private fun sources(): File {
        val here = File("src/main/kotlin")
        return if (here.isDirectory) here else File("app/src/main/kotlin")
    }

    @Test fun theGuardFlagsALiteralSize() {
        assertEquals(1, findings("a\nText(\"x\", fontSize = 9.sp)\n", "F.kt").size)
        assertEquals(listOf("F.kt:1: Text(\"x\", fontSize = 9.sp)"), findings("Text(\"x\", fontSize = 9.sp)", "F.kt"))
        assertEquals(1, findings("val s = 12.sp", "F.kt").size)
        assertTrue(findings("Text(\"x\", style = theme.body())\nval d = (diameter.value * 0.5f).sp", "F.kt").isEmpty())
    }

    @Test fun noViewHardCodesAFontSize() {
        val root = sources()
        assertTrue(root.isDirectory, "sources not found from ${File(".").absolutePath}")
        val found = root.walkTopDown().filter { it.isFile && it.name.endsWith(".kt") && it.name !in setOf<String>("Theme.kt") }
            .sortedBy { it.path }.flatMap { findings(it.readText(), it.relativeTo(root).path) }.toList()
        assertEquals(emptyList(), found, "literal font sizes; use the theme's styles")
    }
}
