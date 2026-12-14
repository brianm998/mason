# 2352: gate scripts' read-only copy on Windows

Decision: keep the read-only copy of the base commit on every target. Unix sets mode bits;
other targets set the `readonly` attribute when no write bit is requested. Not verified on Windows.
