# 2306: the Swift monitor reads standing approvals from `GET /self`

Status: accepted (task 2497).

The daemon ticket left the protobuf project views without standing-approval fields, and
regenerating the Swift/Compose code was out of its scope. The monitor therefore polls `GET /self`
(`standing_approvals`, only projects where it is on) and sends `POST`/`DELETE
/projects/{p}/standing-approval` as raw commands. Whether Always allow is offered is decided from the
hold's lines, mirroring the daemon's own limit (weakening and unreadable waits are never covered);
the daemon stays the authority and refuses what it cannot cover. Replace the polling with a view field
when one exists.
