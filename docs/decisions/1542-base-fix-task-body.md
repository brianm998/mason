# 1542: the base-red fix task carries the failing tests

The fix task for a red base named only suites, so an agent had to ask the owner for the failing test. The body now lists failing tests, panic/error lines (max 40), base commit, batch, related tasks and the log directory. An open task whose title names every failing test is used as the fix instead of filing another. Matching is by title substring; a failure with no readable test name always files a task. Touches landing.rs, a protected guard file, so it waits for owner approval.
