# 3032: Android phone Projects page is read-only

The phone shows counts, health, CI, releases and the placement text, with no Express, Pause or placement
change, like its read-only Releases page. The page logic is a plain function (`phoneProjects`) so JVM tests
cover it. Tone colours are copied into the phone file rather than importing the desktop module.
