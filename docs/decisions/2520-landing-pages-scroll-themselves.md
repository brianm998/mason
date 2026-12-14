# 2520: Landing and Landed pages own their vertical scroll

Decision: the pages wrap themselves in RestoringScroll (flag `scrolls`, default true) rather than each caller adding a ScrollView; the phone Landing tab turns it off on both pages and scrolls them together in one RestoringScroll.
Why: every other long page does this; callers that forgot (pushed page, split pane, MainPane) could not scroll.
