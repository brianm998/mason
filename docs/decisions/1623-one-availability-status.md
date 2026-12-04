# 1623: one availability status per account, computed in one function

Decision: availability (accepting, full, waiting, paused, not_logged_in, down) and `costs_extra_now` are computed by `availability::availability` from plain facts, and added to `ProviderStatus` as typed fields; `status` is kept. Alternative: extend the `status` string, rejected because clients would parse prose. Credits accounts count as not costing extra (prepaid); api accounts always do. No gate, guard or verdict logic changes.
