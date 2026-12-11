# 2110: patch the .deb's xdg calls after packaging

jpackage's postinst fails the install when no system menu directory exists. Compose exposes no hook for the maintainer scripts, so `name-installers.sh` unpacks the .deb, wraps the `xdg-*` calls in `if ! cmd; then warn; fi` and repacks it. The menu entry is still registered where the directories exist. The e2e jobs check `libjvm.so` / `jvm.dll`, since jlink strips the `java` launcher. The workflow change needs owner approval (`.github/workflows/**`).
