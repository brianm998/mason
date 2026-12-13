// SPDX-License-Identifier: GPL-3.0-or-later

//! The `releases` table: a projection of the release events, one row per build.
//! Lists are stored as text: items joined by a newline, fields by a tab, both escaped.

use crate::codec::{esc, unesc};
use mason_core::*;
use rusqlite::{params, Connection, Row};

fn join(items: Vec<Vec<&str>>) -> String {
    items
        .iter()
        .map(|f| f.iter().map(|x| esc(x)).collect::<Vec<_>>().join("\t"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Split stored list text into items of `n` fields.
fn split(text: &str, n: usize) -> Vec<Vec<String>> {
    if text.is_empty() {
        return vec![];
    }
    text.split('\n')
        .map(|line| {
            let mut f: Vec<String> = line
                .split('\t')
                .map(|x| unesc(x).unwrap_or_default())
                .collect();
            f.resize(n, String::new());
            f
        })
        .collect()
}

fn ts(t: Option<Timestamp>) -> String {
    t.map_or("-".into(), |t| t.0.to_string())
}

pub(crate) fn write_record(conn: &Connection, r: &BuildRecord) -> rusqlite::Result<()> {
    let steps = {
        let rows: Vec<Vec<String>> = r
            .steps
            .iter()
            .map(|s| {
                vec![
                    s.name.clone(),
                    s.state.name().to_string(),
                    s.started_at.0.to_string(),
                    ts(s.ended_at),
                    s.reason.clone(),
                ]
            })
            .collect();
        join(
            rows.iter()
                .map(|v| v.iter().map(String::as_str).collect())
                .collect(),
        )
    };
    let runs = join(
        r.runs
            .iter()
            .map(|x| vec![&*x.step, &*x.provider, &*x.run_id, &*x.url])
            .collect(),
    );
    let artifacts = {
        let sizes: Vec<String> = r.artifacts.iter().map(|x| x.size.to_string()).collect();
        join(
            r.artifacts
                .iter()
                .zip(&sizes)
                .map(|(x, size)| vec![&*x.name, &*x.location, size.as_str(), &*x.sha256])
                .collect(),
        )
    };
    let errors = join(r.errors.iter().map(|e| vec![e.as_str()]).collect());
    let lines = {
        let ids: Vec<String> = r.notes_lines.iter().map(|l| l.ids.join(" ")).collect();
        join(
            r.notes_lines
                .iter()
                .zip(&ids)
                .map(|(l, ids)| vec![&*l.section, &*l.text, ids.as_str()])
                .collect(),
        )
    };
    let since = join(r.since_build.iter().map(|e| vec![e.as_str()]).collect());
    conn.execute(
        "INSERT OR REPLACE INTO releases(id, project, train, build, version, tag, base_sha,
            trigger_text, previous_build, last_public, landed, incoming, log_path, created_at,
            steps, runs, artifacts, notes, notes_edited, outcome, errors, cancel_reason,
            visibility, observed, notes_lines, since_build, notes_source, notes_baseline,
            stale_for, ci_override)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                 ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30)",
        params![
            r.id.0 as i64,
            r.project.0 as i64,
            r.train,
            r.build as i64,
            r.version,
            r.tag,
            r.base_sha,
            r.trigger,
            r.previous_build.map(|b| b as i64),
            r.last_public.map(|b| b as i64),
            r.landed,
            r.incoming,
            r.log_path,
            r.created_at.0 as i64,
            steps,
            runs,
            artifacts,
            r.notes,
            r.notes_edited,
            r.outcome.map_or("", |o| o.name()),
            errors,
            r.cancel_reason,
            r.visibility.name(),
            r.observed,
            lines,
            since,
            r.notes_source,
            r.notes_baseline,
            r.stale_for.map(|b| b as i64),
            r.ci_override,
        ],
    )?;
    Ok(())
}

pub(crate) const COLUMNS: &str = "id, project, train, build, version, tag, base_sha, trigger_text,
    previous_build, last_public, landed, incoming, log_path, created_at, steps, runs, artifacts,
    notes, notes_edited, outcome, errors, cancel_reason, visibility, observed, notes_lines,
    since_build, notes_source, notes_baseline, stale_for, ci_override";

pub(crate) fn read_record(r: &Row<'_>) -> rusqlite::Result<BuildRecord> {
    let steps: String = r.get(14)?;
    let runs: String = r.get(15)?;
    let artifacts: String = r.get(16)?;
    let errors: String = r.get(20)?;
    let outcome: String = r.get(19)?;
    let visibility: String = r.get(22)?;
    let lines: String = r.get(24)?;
    let since: String = r.get(25)?;
    let opt = |i: usize| -> rusqlite::Result<Option<u64>> {
        Ok(r.get::<_, Option<i64>>(i)?.map(|v| v as u64))
    };
    Ok(BuildRecord {
        id: ReleaseId(r.get::<_, i64>(0)? as u64),
        project: ProjectId(r.get::<_, i64>(1)? as u64),
        train: r.get(2)?,
        build: r.get::<_, i64>(3)? as u64,
        version: r.get(4)?,
        tag: r.get(5)?,
        base_sha: r.get(6)?,
        trigger: r.get(7)?,
        previous_build: opt(8)?,
        last_public: opt(9)?,
        landed: r.get(10)?,
        incoming: r.get(11)?,
        log_path: r.get(12)?,
        created_at: Timestamp(r.get::<_, i64>(13)? as u64),
        steps: split(&steps, 5)
            .into_iter()
            .map(|f| ReleaseStep {
                name: f[0].clone(),
                state: ReleaseStepState::from_name(&f[1]).unwrap_or(ReleaseStepState::Failed),
                started_at: Timestamp(f[2].parse().unwrap_or(0)),
                ended_at: f[3].parse().ok().map(Timestamp),
                reason: f[4].clone(),
            })
            .collect(),
        runs: split(&runs, 4)
            .into_iter()
            .map(|f| ReleaseProviderRun {
                step: f[0].clone(),
                provider: f[1].clone(),
                run_id: f[2].clone(),
                url: f[3].clone(),
            })
            .collect(),
        // Rows written before sizes were recorded have two fields; `split` pads them.
        artifacts: split(&artifacts, 4)
            .into_iter()
            .map(|f| ReleaseArtifact {
                name: f[0].clone(),
                location: f[1].clone(),
                size: f[2].parse().unwrap_or(0),
                sha256: f[3].clone(),
            })
            .collect(),
        notes: r.get(17)?,
        notes_edited: r.get(18)?,
        outcome: ReleaseOutcome::from_name(&outcome),
        errors: split(&errors, 1)
            .into_iter()
            .map(|f| f[0].clone())
            .collect(),
        cancel_reason: r.get(21)?,
        visibility: ReleaseVisibility::from_name(&visibility).unwrap_or(ReleaseVisibility::Draft),
        observed: r.get(23)?,
        notes_lines: split(&lines, 3)
            .into_iter()
            .map(|f| NoteLine {
                section: f[0].clone(),
                text: f[1].clone(),
                ids: f[2].split_whitespace().map(String::from).collect(),
            })
            .collect(),
        since_build: split(&since, 1).into_iter().map(|f| f[0].clone()).collect(),
        notes_source: r.get(26)?,
        notes_baseline: r.get(27)?,
        stale_for: opt(28)?,
        ci_override: r.get(29)?,
    })
}

/// Every record, oldest first, optionally narrowed to a project and a train.
pub(crate) fn read_all(
    conn: &Connection,
    project: Option<ProjectId>,
    train: Option<&str>,
) -> rusqlite::Result<Vec<BuildRecord>> {
    let mut st = conn.prepare(&format!("SELECT {COLUMNS} FROM releases ORDER BY id"))?;
    let rows = st.query_map([], read_record)?;
    let mut out = vec![];
    for r in rows {
        let r = r?;
        if project.is_none_or(|p| p == r.project) && train.is_none_or(|t| t == r.train) {
            out.push(r);
        }
    }
    Ok(out)
}

/// One line per record for the projection check; the same text from the world and the table.
pub(crate) fn line(r: &BuildRecord) -> String {
    format!("release {r:?}")
}
