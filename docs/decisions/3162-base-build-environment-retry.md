# 3162: a base build with no result is looked at again

When the base's own build gave no result, the batch ended held for the environment and the base
verdict (nobody blamed, "does not build") came late or never, which made
`landing_floor::a_base_that_does_not_build_holds_the_batch_and_blames_nobody` flaky.
`base_builds` now repeats an environmental no-result up to three times in place; other errors and
verdicts return as before. Test seam: an injected text for "base" is used once.
