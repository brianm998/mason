<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2551: resume row records why it was skipped

Status: accepted

The skip reason lives in the existing `batch_resume.heads` column behind a `skipped:` prefix, so no migration is needed. `prune_batch_resume` removes it with the batch like any row. landing.rs is protected: the owner must approve it.
