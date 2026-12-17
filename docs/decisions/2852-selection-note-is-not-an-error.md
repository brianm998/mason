# 2852: a selection note is not a suite's first error

Decision: MASON's own selection notes are not output of the suite, so they never serve as its first error. A batch red that names neither a test nor an error is unknown and is not called "different" from the base's red. Touches landing.rs (protected: owner approval).
