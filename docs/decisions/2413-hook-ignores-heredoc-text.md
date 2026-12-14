# 2413: the session hook ignores here-document text

The hook classified each line of a here-document as a command, so writing an exit script
that mentions a test run was refused on a coordinator-only Mac. It now reuses the guard's
flattening. This does not weaken the hook: here-documents fed to a shell stay classified,
and commands after the here-document are classified as before. Substitutions inside quotes
are now classified too (stricter than before).
