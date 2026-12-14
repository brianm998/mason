# 2392: the editor's Apply keeps untouched files and signs off

Apply writes only changed files, reads base files without trimming, commits as the
repository's configured identity (fallback MASON) with a Signed-off-by trailer, and updates
the local tracking ref after the push. The monitors say plainly that an edit is a draft.
