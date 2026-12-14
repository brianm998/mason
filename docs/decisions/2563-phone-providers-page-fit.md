<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2563 The phone's Providers page stacks its header

The header's single row had a minimum width wider than a phone, which widened the whole scrolled page. On the phone (`compact`) the header, routing control and wait rows now stack and wrap, and the page content is capped to the proposed width. Mac and iPad keep the one-row header. A preference probe on page parts lets a test assert that every part sits inside the page padding at each phone size.
