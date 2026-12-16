<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2584 Compose Home uses the Landing page’s project order

The Home preview and Landing page use the same layout rules for busy and waiting projects. Compose retains its Landing page sort, which puts live batches first, then sorts by task count, debt count, and project name. The preview uses Swift’s limits of three project cards and four running batch tasks per card.

Selecting a preview project stores its name for the Landing page to reveal. The Landing page consumes the request after revealing the project, and leaving Landing clears a pending request. The regular section header and pill open Landing through the existing history navigation.
