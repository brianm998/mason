<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2526: TestFlight crash reports through a Swift tool and a manual workflow

Status: accepted

The tool is Swift (CryptoKit signs the ES256 token, so no dependency) and takes the bundle id as an argument so other apps can use it. Agents run it through a manual-only workflow so the key stays in GitHub secrets. Offline mode reads a folder of recorded responses so tests and the exit script need no network. The dSYMs are kept per build number for 90 days so unsymbolicated logs can be read later.
