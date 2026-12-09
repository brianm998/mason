// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import mason.android.ui.openGraphCard
import mason.monitor.Page
import kotlin.test.Test
import kotlin.test.assertEquals

/** Task #2093: a tap on a card of the graph page opens that task's page. */
class GraphCardTapTest {
    @Test fun cardTapNavigatesToTheTasksPage() {
        val opened = mutableListOf<Page>()
        openGraphCard(42, opened::add)
        assertEquals(listOf<Page>(Page.Task(42)), opened)
    }
}
