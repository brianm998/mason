# 2130: one iOS Settings screen, a connection pill

Decision: remove the gear overlay; the iOS Settings screen replaces the Settings page through an
environment value (`iosChrome`), so no page code is duplicated and the Mac is unchanged. The
screen lives in MonitorUI so it is tested offscreen; the app supplies the pairing and push parts.
Consequence: Settings shows the Mac's proposal/route sections no longer on iOS.
