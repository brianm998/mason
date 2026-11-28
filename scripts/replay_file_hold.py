#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Replay the merge-conflict send-backs of a window against variants of the file hold (task 1270).

Read only: opens the daemon store with mode=ro and runs `git log` in a checkout. Changes nothing.

    python3 -I scripts/replay_file_hold.py --store STORE.db --repo . [--project 1] [--days 14]
        [--end-ms MS] [--hold-secs 7200] [--json OUT.json]

Variants (see docs/stages/s1347.md for the model):
  a  today's rule: the other task is in Testing, Review or Landing and the later task names a
     file it changes.
  b  as (a), and the other task may also be in Developing (its final changed files stand in
     for its live branch diff).
  c  as (a), plus a hot-file list: the 10 files with most conflicts in the 14 days before the
     window; a hot file counts as named by every queued task ("blind"), or only by tasks that
     really changed it ("oracle", an upper bound on what the list can catch).
  d  (b) and (c) together.
"""
import argparse
import collections
import json
import re
import sqlite3
import subprocess
import sys
import fnmatch

IN_FLIGHT_A = {"testing", "review", "landing"}
IN_FLIGHT_B = IN_FLIGHT_A | {"developing"}
# What the project config ignored before 2026-11-26 (the footer's files); today it ignores none.
IGNORE = [
    "docs/self-hosting.md",
    "scripts/run-exit-scripts.sh",
    "scripts/check-spdx.sh",
    "scripts/check-pure.sh",
]


def paths_in_body(body):
    """The same rule as file_hold.rs `paths_in_body`."""
    out = []
    for w in re.split(r"[\s`\"'()\[\],;*]+", body):
        w = w.rstrip(".:")
        m = re.match(r"^(.*):(\d+)$", w)
        if m:
            w = m.group(1)
        if w.startswith("./"):
            w = w[2:]
        last = w.rsplit("/", 1)[-1]
        ok = (
            "/" in w
            and "://" not in w
            and not w.startswith("/")
            and ".." not in w
            and "." in last
            and last.rsplit(".", 1)[0] != ""
            and re.fullmatch(r"[A-Za-z0-9]+", last.rsplit(".", 1)[1] or "") is not None
        )
        if ok and w not in out:
            out.append(w)
    return out


def changing_text(body):
    """The same rule as file_hold.rs `changing_text`: no Trust section, no footer."""
    out, in_trust = [], False
    for line in body.split("\n"):
        if line.startswith("How to work in this repository"):
            break
        if line.startswith("**Trust**"):
            in_trust = True
        elif line.startswith("**") and "**" in line[2:]:
            in_trust = False
        if not in_trust:
            out.append(line)
    return "\n".join(out)


def ignored(f):
    return any(fnmatch.fnmatch(f, g) for g in IGNORE)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--store", required=True)
    ap.add_argument("--repo", default=".")
    ap.add_argument("--tasks-dir", help="the daemon's t/ directory (for plan.json)")
    ap.add_argument("--project", type=int, default=1)
    ap.add_argument("--days", type=int, default=14)
    ap.add_argument("--end-ms", type=int)
    ap.add_argument("--hold-secs", type=int, default=7200)
    ap.add_argument("--rev", default="origin/develop")
    ap.add_argument("--json")
    a = ap.parse_args()
    db = sqlite3.connect(f"file:{a.store}?mode=ro", uri=True)
    ev = db.execute("select seq,at,kind,payload from events order by seq").fetchall()
    end = a.end_ms or ev[-1][1]
    w0 = end - a.days * 86400_000
    p0 = w0 - a.days * 86400_000
    first_at = ev[0][1]

    # Task ids are the order of task_filed events (across projects).
    filed = {}
    n = 0
    for seq, at, kind, pl in ev:
        if kind == "task_filed":
            n += 1
            f = pl.split("\t", 8)
            filed[n] = dict(
                project=int(f[0]),
                at=at,
                explored=f[4] in ("1", "true"),
                body=f[8] if len(f) > 8 else "",
            )
    mine = {t for t, f in filed.items() if f["project"] == a.project}

    # State timeline: list of (at, state) per task.
    tl = collections.defaultdict(list)
    landed = {}
    first_dev = {}
    batch_end = {}
    conflicts = []
    for seq, at, kind, pl in ev:
        f = pl.split("\t")
        if kind == "admitted" and f[0].isdigit():
            t = int(f[0])
            st = f[3] if len(f) > 3 else "developing"
            tl[t].append((at, st))
            if st == "developing":
                first_dev.setdefault(t, at)
        elif kind == "step_succeeded":
            t = int(f[0])
            st = f[2] if len(f) > 2 else ""
            if st == "landed" or (len(f) == 2 and f[1] == ""):
                st = "landed"
                landed.setdefault(t, at)
            tl[t].append((at, st))
            if st == "developing":
                first_dev.setdefault(t, at)
        elif kind == "sent_back":
            t = int(f[0])
            tl[t].append((at, "developing"))
            first_dev.setdefault(t, at)
            reason = f[1] if len(f) > 1 else ""
            m = re.search(r"(conflicts with the rest of its batch in|conflicts with origin/develop in:|landed line\(s\) in:) (.*)$", reason)
            if m and w0 < at <= end:
                kinds = {"conflicts with the rest of its batch in": "batch",
                         "conflicts with origin/develop in:": "branch",
                         "landed line(s) in:": "dropped"}
                files = [x.strip() for x in m.group(2).split(",") if x.strip()]
                conflicts.append(dict(task=t, at=at, kind=kinds[m.group(1)], files=files, seq=seq))
        elif kind in ("canceled", "closed_no_change"):
            tl[int(f[0])].append((at, "closed"))

    def state_at(t, ms):
        s = None
        for at, st in tl.get(t, []):
            if at <= ms:
                s = st
            else:
                break
        return s

    # Final changed files of each landed task: merge commits on the first-parent history.
    files_of = {}
    log = subprocess.run(
        ["git", "-C", a.repo, "log", "--first-parent", "-m", "--name-only", "--format=@@%s", a.rev],
        capture_output=True, text=True, check=True).stdout
    cur = None
    for line in log.split("\n"):
        if line.startswith("@@"):
            ids = [int(x) for x in re.findall(r"mason/mason/t(\d+)", line)]
            cur = ids if line.startswith("@@Merge branch") else None
            for t in cur or []:
                files_of.setdefault(t, set())
        elif line and cur:
            for t in cur:
                files_of[t].add(line)

    _named = {}

    def named(t):
        if t not in _named:
            _named[t] = _named_uncached(t)
        return _named[t]

    def _named_uncached(t):
        """Files task t names (plan.json files; else, if explored, its body)."""
        import os
        fl = []
        if a.tasks_dir:
            p = os.path.join(a.tasks_dir, str(t), "plan.json")
            if os.path.exists(p):
                try:
                    for x in json.load(open(p)).get("files", []) or []:
                        fl += paths_in_body(str(x))
                except Exception:
                    pass
        src = "plan" if fl else None
        if not fl and filed[t]["explored"]:
            fl, src = paths_in_body(changing_text(filed[t]["body"])), "body"
        if not fl:
            fl, src = paths_in_body(changing_text(filed[t]["body"])), "body-unexplored"
        return [f for f in fl if not ignored(f)], src

    # Hot files: conflicts in the 14 days before the window (data may cover less).
    hot_count = collections.Counter()
    for seq, at, kind, pl in ev:
        if kind == "sent_back" and p0 < at <= w0 and int(pl.split("\t")[0]) in mine:
            f = pl.split("\t")
            m = re.search(r"(?:in:|its batch in|line\(s\) in:) (.*)$", f[1]) if len(f) > 1 else None
            if m and "onflict" in f[1]:
                for x in m.group(1).split(","):
                    hot_count[x.strip()] += 1
    hot = [f for f, _ in hot_count.most_common(10)]
    prior_days = (w0 - max(p0, first_at)) / 86400_000

    def ready(t):
        return filed[t]["at"] if filed[t]["explored"] else first_dev.get(t, filed[t]["at"])

    def qualifying(e, ms, states):
        return state_at(e, ms) in states

    def span_start(e, ms, states):
        """When E's current qualifying span began."""
        st = ms
        for at, s_ in tl.get(e, []):
            if at <= ms:
                st = at if s_ in states else ms + 1
        return min(st, ms)

    def overlap(e, l, variant):
        """Does the hold of L behind E fire on files, under the variant (ignoring the state)?"""
        nm, _ = named(l)
        ef = {f for f in files_of.get(e, ()) if not ignored(f)}
        if variant in ("a", "b"):
            return bool(set(nm) & ef)
        if variant in ("c", "d"):
            return bool(set(nm) & ef) or bool(set(hot) & ef)
        if variant in ("a-perfect", "b-perfect"):
            # the later task names exactly the files it finally changes
            return bool({f for f in files_of.get(l, set()) if not ignored(f)} & ef)
        if variant == "c-oracle" or variant == "d-oracle":
            lf = files_of.get(l, set())
            return bool(set(nm) & ef) or bool((set(hot) & ef) and (set(hot) & lf))
        raise ValueError(variant)

    def states_for(v):
        return IN_FLIGHT_B if v in ("b", "d", "d-oracle", "b-perfect") else IN_FLIGHT_A

    # Replay each conflict.
    rows = []
    conflicts = [c for c in conflicts if c["task"] in mine]
    for c in conflicts:
        t, T, F = c["task"], c["at"], set(c["files"])
        lo = first_dev.get(t, T)
        cands = []
        for x in files_of:
            if x == t or x not in mine or x not in landed:
                continue
            common = F & files_of[x]
            if not common:
                continue
            # X's life [first_dev, landed] overlaps A's [first_dev, T]
            if first_dev.get(x, 0) <= T and landed[x] >= lo:
                cands.append((len(common), -abs(landed[x] - T), x, sorted(common)))
        row = dict(task=t, at=T, kind=c["kind"], files=c["files"], other=None, common=[])
        if cands:
            cands.sort(reverse=True)
            _, _, x, common = cands[0]
            row.update(other=x, common=common)
            # the later starter is the one a hold would delay
            dt, dx = first_dev.get(t, T), first_dev.get(x, T)
            later, earlier = (t, x) if dt >= dx else (x, t)
            row["later"], row["earlier"] = later, earlier
            dl = first_dev[later]
            land_e = landed.get(earlier, end)
            row["named_src"] = named(later)[1]
            for v in ("a", "b", "c", "d", "c-oracle", "d-oracle", "a-perfect", "b-perfect"):
                in_state = qualifying(earlier, dl, states_for(v))
                names = overlap(earlier, later, v)
                ok = in_state and names
                why = "caught"
                if not in_state:
                    why = "other not in flight at start (%s)" % state_at(earlier, dl)
                elif not names:
                    why = "later task names no file the other changes"
                else:
                    # the hold must end (E lands) within the limit counted from when it began
                    s = max(ready(later), span_start(earlier, dl, states_for(v)))
                    if land_e - s > a.hold_secs * 1000:
                        ok, why = False, "hold would lapse before the other lands"
                row[v], row[v + "_why"] = ok, why
        rows.append(row)

    # Cost: extra waiting of every task started in the window, per variant (blind lists).
    def hold_extra(l, v):
        """Extra ms beyond the real start that task L would be held, against everything."""
        dl = first_dev.get(l)
        if dl is None or l not in mine:
            return 0
        sts = states_for(v)
        blind_hot = v in ("c", "d")
        nm, _ = named(l)
        if not nm and not blind_hot:
            return 0
        end_hold, s = dl, ready(l)
        # chain: keep extending while some other task overlaps in a qualifying state
        spans = []
        for e in mine:
            if e == l or e not in files_of:
                continue
            ef = {f for f in files_of[e] if not ignored(f)}
            if not ((set(nm) & ef) or (blind_hot and set(hot) & ef)):
                continue
            # qualifying intervals of e
            seq_ = tl.get(e, [])
            for i, (at, st) in enumerate(seq_):
                nxt = seq_[i + 1][0] if i + 1 < len(seq_) else end
                if st in sts and at <= nxt:
                    spans.append((at, nxt))
        cur, chain_lo, moved = dl, dl, True
        while moved:
            moved = False
            for lo_, hi_ in spans:
                if lo_ <= cur < hi_:
                    cur, chain_lo, moved = hi_, min(chain_lo, lo_), True
        if cur == dl:
            return 0
        return max(0, min(cur, max(ready(l), chain_lo) + a.hold_secs * 1000) - dl)

    started = [t for t in mine if t in first_dev and w0 < first_dev[t] <= end]
    cost = {}
    held_n = {}
    for v in ("a", "b", "c", "d"):
        ex = [hold_extra(t, v) for t in started]
        cost[v] = sum(ex) / 3600_000
        held_n[v] = sum(1 for x in ex if x > 0)

    total = len(rows)
    attributed = [r for r in rows if r["other"]]
    out = dict(
        window_start_ms=w0, window_end_ms=end, hot=hot, hot_counts=[hot_count[h] for h in hot],
        prior_days_with_data=round(prior_days, 1), conflicts=total, attributed=len(attributed),
        landed_in_window=sum(1 for t in landed if w0 < landed[t] <= end and t in mine),
        started_in_window=len(started), cost_task_hours=cost, tasks_held=held_n,
        caught={v: sum(1 for r in attributed if r.get(v)) for v in ("a", "b", "c", "d", "c-oracle", "d-oracle", "a-perfect", "b-perfect")},
        kinds=dict(collections.Counter(r["kind"] for r in rows)),
        file_counts=collections.Counter(f for r in rows for f in r["files"]).most_common(15),
        why={v: dict(collections.Counter(r[v + "_why"].split(" (")[0] for r in attributed)) for v in ("a", "b", "c", "d")},
        rows=rows,
    )
    if a.json:
        json.dump(out, open(a.json, "w"), indent=1)
    d = dict(out)
    d.pop("rows")
    print(json.dumps(d, indent=1))


if __name__ == "__main__":
    sys.exit(main())
