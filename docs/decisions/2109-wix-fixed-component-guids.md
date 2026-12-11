# 2109: fixed component GUIDs in the Windows .msi

Decision: all components use hard-coded GUIDs and an HKCU registry keypath, files not keypaths.
Why: WiX v3 cannot auto-generate a GUID for a component with a registry keypath and files, and
per-user installs (ICE38/ICE64) want an HKCU keypath. The GUIDs must never change: Windows Installer
tracks components by them. Not verified locally (needs WiX on Windows).
