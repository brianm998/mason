// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import kotlin.test.Test
import kotlin.test.assertEquals

class NumberEntryRuleTest {
    @Test fun parsesInRange() {
        assertEquals(NumberEntryRule.Outcome.Value(60), NumberEntryRule.parse("60", 1..200))
        assertEquals(NumberEntryRule.Outcome.Value(1), NumberEntryRule.parse("1", 1..200))
        assertEquals(NumberEntryRule.Outcome.Value(200), NumberEntryRule.parse("200", 1..200))
    }

    @Test fun rejectsOutOfRange() {
        assertEquals(NumberEntryRule.Outcome.Invalid("1 to 200"), NumberEntryRule.parse("0", 1..200))
        assertEquals(NumberEntryRule.Outcome.Invalid("1 to 200"), NumberEntryRule.parse("201", 1..200))
        assertEquals(NumberEntryRule.Outcome.Invalid("1 to 200"), NumberEntryRule.parse("-3", 1..200))
    }

    @Test fun rejectsNonNumber() {
        assertEquals(NumberEntryRule.Outcome.Invalid("0 to 10"), NumberEntryRule.parse("", 0..10))
        assertEquals(NumberEntryRule.Outcome.Invalid("0 to 10"), NumberEntryRule.parse("abc", 0..10))
        assertEquals(NumberEntryRule.Outcome.Invalid("0 to 10"), NumberEntryRule.parse("3.5", 0..10))
    }

    @Test fun trimsWhitespace() {
        assertEquals(NumberEntryRule.Outcome.Value(42), NumberEntryRule.parse("  42 \n", 1..50))
    }

    @Test fun rangeHint() {
        assertEquals("5 to 3600", NumberEntryRule.hint(5..3600))
    }
}
