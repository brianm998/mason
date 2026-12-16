# 2629: one-task CI worlds use max_size = 1

Decision: worlds whose tests file one task use `max_size = 1` so `form_batch`'s `full` rule forms the batch at once. The window is not shortened, because a short window races the filing of tasks in tests that copy the strings. Tests that file several tasks keep their larger `max_size`.
