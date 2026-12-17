# 2891: Android phone graph board layout

Decision: the phone reuses the shared geometry and the model's layout choice, adding only drawing and a
compact dropdown menu; label wording sits in plain helpers (`phoneGroupTitle`) so a unit test reaches it
without a compose runtime. Alternative (a phone-specific layout) would drift from the desktop clients.
See docs/stages/s3138.md for what was not verified.
