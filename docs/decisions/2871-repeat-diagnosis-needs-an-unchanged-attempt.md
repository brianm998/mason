# 2871: a moved head or base does not wait on a repeat diagnosis

A held diagnosis stops the automatic retry only while the last automatic attempt's fingerprint
(task head, base tip, failure signature) is unchanged. When the head or the base tip moved, the
failure is a new attempt and is retried (#2921).
