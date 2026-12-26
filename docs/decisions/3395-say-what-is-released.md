# 3395: the documents say what is released

Decision: README, install guide, release guides and download page name the published release and
call the Windows daemon a preview. The Homebrew formula template (all-zero checksums, no tap) is
removed; a tap can come later with real checksums. The install guide and download page say that
`scripts/install.sh` cannot yet download from the published releases, because it asks for
unversioned archive names and `vX.Y.Z` tags; fixing the script is a trust-file change, filed
separately. No protected file touched.
