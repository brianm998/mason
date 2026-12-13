# 2388: e2e throwaway keys use minisign's default, no -E

Status: accepted.

The e2e jobs run on Ubuntu's minisign 0.11 and brew minisign, where `-E` does not exist and the
default key is Ed25519, which is what install.sh pins. They generate keys with `-G -f -W` only.
Owner keys keep `-E` (decision 2126), because minisign 2 defaults to a different algorithm.
