// SPDX-License-Identifier: GPL-3.0-or-later

//! What `deep`/`light` and `low`/`medium`/`high` mean for each provider: the
//! built-in table, then `<config dir>/providers/<provider>.toml` (machine-wide),
//! then `[provider.<provider>]` in the project file, entry by entry. (A project file
//! that has such tables names its provider with `use` in `[provider]`, because TOML
//! cannot also hold `provider = "codex"`.) The pure
//! parts live in `mason_definition::tiers`; this module only reads the files.

use crate::config::Provider;
use mason_definition::tiers::{
    parse_diagnose, parse_table, Entry, Level, MapSource, Mapping, Tier,
};
use std::path::Path;
use toml_edit::DocumentMut;

pub fn name(p: Provider) -> &'static str {
    p.name()
}

/// The efforts the provider's CLI accepts.
pub fn effort_levels(p: Provider) -> Vec<String> {
    (crate::adapter_registry::desc(p).effort_levels)()
}

/// A provider's mapping as it is in force, and what was wrong in the files.
#[derive(Clone, Debug)]
pub struct Effective {
    pub mapping: Mapping,
    /// The provider file's `[diagnose]` pair, if it has a good one.
    pub diagnose_file: Option<Entry>,
    pub problems: Vec<String>,
}

/// Build the mapping for `provider`. A provider file with any problem is
/// ignored whole (the built-in table stays for that provider until it is
/// fixed); a bad entry in the project file is ignored on its own.
pub fn effective(config_dir: &Path, provider: Provider, project_text: &str) -> Effective {
    let pname = name(provider);
    let efforts = effort_levels(provider);
    let mut mapping = Mapping::builtin(pname);
    let mut problems = vec![];
    let mut diagnose_file = None;

    let path = config_dir.join("providers").join(format!("{pname}.toml"));
    match std::fs::read_to_string(&path) {
        Ok(text) => match parse_provider_text(&text, &efforts) {
            Ok((good, dg)) => {
                diagnose_file = dg;
                mapping.overlay(good, MapSource::ProviderFile);
            }
            Err(bad) => problems.extend(bad.into_iter().map(|b| {
                format!(
                    "{}: {b}; the built-in mapping is used for {pname} until it is fixed",
                    path.display()
                )
            })),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => problems.push(format!("{}: cannot be read ({e})", path.display())),
    }

    if let Some(t) = project_text
        .parse::<DocumentMut>()
        .ok()
        .as_ref()
        .and_then(|d| d.get("provider"))
        .and_then(|p| p.as_table_like())
        .and_then(|p| p.get(pname))
        .and_then(|p| p.as_table_like())
    {
        let (good, bad) = parse_table(t, &efforts);
        mapping.overlay(good, MapSource::ProjectFile);
        problems.extend(
            bad.into_iter()
                .map(|b| format!("project file [provider.{pname}]: {b}; that entry is ignored")),
        );
    }
    Effective {
        mapping,
        diagnose_file,
        problems,
    }
}

/// What a provider file says: its tier entries and its `[diagnose]` pair, or every problem.
/// Any problem voids the whole file (see [`effective`]); [`set_cell`] runs its result through this.
pub type FileEntries = (Vec<(Tier, Level, Entry)>, Option<Entry>);

pub fn parse_provider_text(text: &str, efforts: &[String]) -> Result<FileEntries, Vec<String>> {
    let doc = text
        .parse::<DocumentMut>()
        .map_err(|e| vec![format!("not valid TOML ({e})")])?;
    let (good, mut bad) = parse_table(doc.as_table(), efforts);
    let mut diagnose = None;
    if let Some(t) = doc.get("diagnose") {
        match t.as_table_like().map(|t| parse_diagnose(t, efforts)) {
            Some(Ok(e)) => diagnose = Some(e),
            Some(Err(b)) => bad.extend(b),
            None => bad
                .push("diagnose must be a table like { model = \"...\", effort = \"...\" }".into()),
        }
    }
    if bad.is_empty() {
        Ok((good, diagnose))
    } else {
        Err(bad)
    }
}

/// The text of a provider file with one cell set (`model` non-empty) or removed (`model` empty:
/// back to the built-in mapping). `tier` is deep, light, strong or `diagnose` (then `level` is
/// ignored). Comments and every other cell stay. The result is parsed like [`effective`] parses
/// it; any problem refuses the edit and the caller leaves the file as it was.
pub fn set_cell(
    text: &str,
    efforts: &[String],
    tier: &str,
    level: &str,
    model: &str,
    effort: Option<&str>,
) -> Result<String, String> {
    use toml_edit::{value, InlineTable, Item, Table};
    let mut doc = text
        .parse::<DocumentMut>()
        .map_err(|e| format!("the provider file is not valid TOML ({e}); fix it by hand first"))?;
    let diagnose = tier == "diagnose";
    if !diagnose {
        Tier::parse(tier)
            .filter(|_| tier != "fast")
            .ok_or_else(|| {
                format!("`{tier}` is not a tier; tiers are deep, light, strong, diagnose")
            })?;
        Level::parse(level)
            .ok_or_else(|| format!("`{level}` is not a level; levels are low, medium, high"))?;
    }
    if model.trim().is_empty() {
        if diagnose {
            doc.remove("diagnose");
        } else if let Some(t) = doc.get_mut(tier).and_then(|t| t.as_table_like_mut()) {
            t.remove(level);
            if t.is_empty() {
                doc.remove(tier);
            }
        }
    } else {
        let mut cell = InlineTable::new();
        cell.insert("model", model.into());
        if let Some(e) = effort {
            cell.insert("effort", e.into());
        }
        if diagnose {
            let mut t = Table::new();
            t.insert("model", value(model));
            if let Some(e) = effort {
                t.insert("effort", value(e));
            }
            doc.insert("diagnose", Item::Table(t));
        } else {
            if doc.get(tier).and_then(|t| t.as_table_like()).is_none() {
                doc.insert(tier, Item::Table(Table::new()));
            }
            doc[tier]
                .as_table_like_mut()
                .ok_or_else(|| format!("`{tier}` is not a table"))?
                .insert(level, value(cell));
        }
    }
    let new = doc.to_string();
    parse_provider_text(&new, efforts).map_err(|bad| {
        format!(
            "the provider file would have problems, so nothing was written: {}",
            bad.join("; ")
        )
    })?;
    Ok(new)
}

/// The model and effort of the diagnosis session: the project's `diagnose_model` and
/// `diagnose_effort`, then the provider file's `[diagnose]`, then the built-in pair.
pub fn diagnose_entry(
    eff: &Effective,
    provider: Provider,
    project: (Option<String>, Option<String>),
) -> (Entry, MapSource) {
    mason_definition::tiers::resolve_diagnose(
        mason_definition::tiers::builtin_diagnose(name(provider), &eff.mapping),
        eff.diagnose_file.clone(),
        Entry {
            model: project.0,
            effort: project.1,
        },
    )
}

/// The model and effort of the repeated-red diagnosis (task 1269): the deep tier's entry, then
/// the project's `diagnose_repeat_model` and `diagnose_repeat_effort`.
pub fn repeat_entry(
    eff: &Effective,
    project: (Option<String>, Option<String>),
) -> (Entry, MapSource) {
    mason_definition::tiers::resolve_diagnose(
        eff.mapping.entry(
            mason_definition::tiers::Tier::Deep,
            mason_definition::tiers::Level::default(),
        ),
        None,
        Entry {
            model: project.0,
            effort: project.1,
        },
    )
}

/// One account's mapping as the Providers page shows it (#3309): every tier-level row and the
/// two diagnosis rows with their source and the projects that override them, then the adapter's
/// models, strongest first. The mapping belongs to the adapter, so accounts of one adapter show
/// the same rows. Later tasks (writes, usage, model facts) extend this one function.
pub fn provider_view(
    d: &crate::daemon::Daemon,
    account: &str,
) -> Option<mason_protocol::ProviderModelsView> {
    use mason_protocol::{
        ProviderModelOption, ProviderModelOverride, ProviderModelRow, ProviderModelsView,
    };
    let accounts = d.accounts.get();
    let acct = accounts.iter().find(|a| a.name == account)?;
    let provider = acct.adapter;
    let adapter = name(provider);
    let shared = accounts.iter().filter(|a| a.adapter == provider).count() > 1;
    let eff = effective(&d.cfg.config_dir, provider, "");
    let projects = d.projects();
    // Each project's own layer, by project id.
    let layers: Vec<(String, Effective, &crate::config::ProjectCfg)> = projects
        .values()
        .map(|p| {
            (
                p.id.clone(),
                effective(&d.cfg.config_dir, provider, &p.overlay_text),
                *p,
            )
        })
        .collect();
    let text = |e: &Entry| {
        (
            e.model.clone().unwrap_or_default(),
            e.effort.clone().unwrap_or_default(),
        )
    };
    let now = crate::daemon::now_ms();
    let (launches, usage) = crate::tier_uses::load(d, now);
    let stats = crate::tier_uses::summarize(&launches, &usage, adapter, now);
    let mut rows = vec![];
    for t in mason_definition::tiers::Tier::ALL {
        for l in mason_definition::tiers::Level::ALL {
            let (e, src) = eff
                .mapping
                .get(t, l)
                .map(|(e, s)| (e.clone(), *s))
                .unwrap_or((Entry::default(), MapSource::Builtin));
            let (model, effort) = text(&e);
            let overrides = layers
                .iter()
                .filter_map(|(id, le, _)| {
                    let (pe, ps) = le.mapping.get(t, l)?;
                    (*ps == MapSource::ProjectFile).then(|| {
                        let (model, effort) = text(pe);
                        ProviderModelOverride {
                            project: id.clone(),
                            model,
                            effort,
                        }
                    })
                })
                .collect();
            let cell = crate::tier_uses::cell(&stats, t.name(), l.name());
            rows.push(ProviderModelRow {
                tier: t.name().into(),
                level: l.name().into(),
                model,
                effort,
                source: src.label().into(),
                overrides,
                uses: crate::tier_uses::uses_of(d, adapter, t.name(), l.name()),
                last_7_days: Some(mason_protocol::ProviderTierUsage {
                    sessions: cell.sessions,
                    tasks: cell.tasks,
                    tokens: cell.tokens,
                    share: cell.share,
                }),
                idle: cell.idle,
            });
        }
    }
    let (dg, dsrc) = diagnose_entry(&eff, provider, (None, None));
    let (rp, rsrc) = repeat_entry(&eff, (None, None));
    for (tier, (e, src), pick) in [
        ("diagnose", (dg, dsrc), 0),
        ("repeat_diagnose", (rp, rsrc), 1),
    ] {
        let (model, effort) = text(&e);
        let overrides = layers
            .iter()
            .filter_map(|(id, _, p)| {
                let (m, f) = if pick == 0 {
                    (&p.diagnose_model, &p.diagnose_effort)
                } else {
                    (&p.diagnose_repeat_model, &p.diagnose_repeat_effort)
                };
                (m.is_some() || f.is_some()).then(|| ProviderModelOverride {
                    project: id.clone(),
                    model: m.clone().unwrap_or_default(),
                    effort: f.clone().unwrap_or_default(),
                })
            })
            .collect();
        rows.push(ProviderModelRow {
            tier: tier.into(),
            level: String::new(),
            model,
            effort,
            source: src.label().into(),
            overrides,
            // Diagnosis sessions leave no launch row yet, so they have no counts and are never
            // flagged idle.
            uses: vec![mason_protocol::ProviderTierUse {
                kind: "internal".into(),
                name: tier.into(),
                project: String::new(),
                description: if pick == 0 {
                    "diagnoses a red test run".into()
                } else {
                    "diagnoses a run that went red again".into()
                },
            }],
            last_7_days: None,
            idle: false,
        });
    }
    let (_, caps) = crate::jobs::provider_caps_of(provider);
    let mut offered = caps.models.clone();
    offered.extend(
        accounts
            .iter()
            .filter(|a| a.adapter == provider)
            .filter_map(|a| a.model.clone()),
    );
    let weeks = crate::usage::model_weeks(d, provider, &offered);
    let week_of = |m: &str| {
        weeks
            .get(m)
            .cloned()
            .unwrap_or_else(crate::usage::no_sessions_week)
    };
    let mut models: Vec<ProviderModelOption> = caps
        .models
        .iter()
        .map(|m| {
            let info = caps.model_efforts.iter().find(|i| &i.slug == m);
            let fact = caps.model_facts.iter().find(|f| &f.slug == m);
            ProviderModelOption {
                model: m.clone(),
                name: info.map_or_else(|| m.clone(), |i| i.display_name.clone()),
                cli_default: false,
                description: info
                    .map(|i| i.description.clone())
                    .filter(|t| !t.is_empty())
                    .or_else(|| fact.map(|f| f.description.clone()))
                    .unwrap_or_default(),
                context_window: info
                    .and_then(|i| i.context_window)
                    .or_else(|| fact.and_then(|f| f.context_window))
                    .unwrap_or(0),
                week: Some(week_of(m)),
            }
        })
        .collect();
    // A local model account: the server and node config describe its one model.
    for a in accounts.iter().filter(|a| a.adapter == provider) {
        let (Some(m), Some(server)) = (a.model.as_ref(), a.server) else {
            continue;
        };
        if models.iter().any(|o| &o.model == m) {
            continue;
        }
        models.push(ProviderModelOption {
            model: m.clone(),
            name: m.clone(),
            cli_default: false,
            description: format!(
                "Local model on {} ({server:?}){}",
                a.node.as_deref().unwrap_or("this machine"),
                a.endpoint
                    .as_deref()
                    .map(|e| format!(" at {e}"))
                    .unwrap_or_default()
            ),
            context_window: a.context.unwrap_or(0),
            week: Some(week_of(m)),
        });
    }
    // Where the built-in table leaves the model unset (Codex), the CLI's own default is a choice.
    if Mapping::builtin(adapter)
        .rows()
        .any(|(_, _, e, _)| e.model.is_none())
    {
        models.push(ProviderModelOption {
            model: String::new(),
            name: "CLI default".into(),
            cli_default: true,
            ..Default::default()
        });
    }
    Some(ProviderModelsView {
        account: account.into(),
        adapter: adapter.into(),
        shared,
        shared_text: if shared {
            format!("shared by every {adapter} account")
        } else {
            String::new()
        },
        rows,
        models,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_definition::tiers::{Level, Tier};

    fn dir_with(file: Option<(&str, &str)>) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        if let Some((n, t)) = file {
            std::fs::create_dir_all(d.path().join("providers")).unwrap();
            std::fs::write(d.path().join("providers").join(n), t).unwrap();
        }
        d
    }

    #[test]
    fn no_files_means_the_builtin_mapping() {
        let d = dir_with(None);
        let e = effective(d.path(), Provider::Claude, "");
        assert!(e.problems.is_empty());
        assert_eq!(e.mapping, Mapping::builtin("claude"));
    }

    #[test]
    fn the_provider_file_then_the_project_file_override_entry_by_entry() {
        let d = dir_with(Some((
            "claude.toml",
            "[deep]\nhigh = { model = \"opus\", effort = \"max\" }\nlow = { model = \"o2\" }\n",
        )));
        let e = effective(
            d.path(),
            Provider::Claude,
            "[provider.claude.deep]\nlow = { model = \"proj\" }\n",
        );
        assert!(e.problems.is_empty(), "{:?}", e.problems);
        let (hi, s) = e.mapping.get(Tier::Deep, Level::High).unwrap();
        assert_eq!(
            (hi.model.as_deref(), hi.effort.as_deref(), s),
            (Some("opus"), Some("max"), &MapSource::ProviderFile)
        );
        let (lo, s) = e.mapping.get(Tier::Deep, Level::Low).unwrap();
        assert_eq!(
            (lo.model.as_deref(), s),
            (Some("proj"), &MapSource::ProjectFile)
        );
        assert_eq!(
            e.mapping.get(Tier::Light, Level::Low).unwrap().1,
            MapSource::Builtin
        );
    }

    #[test]
    fn a_codex_mapping_may_name_ultra() {
        let d = dir_with(Some((
            "codex.toml",
            "[deep]\nhigh = { model = \"gpt-6.3-astra\", effort = \"ultra\" }\nlow = { model = \"gpt-6-luna\" }\n",
        )));
        let e = effective(d.path(), Provider::Codex, "");
        assert!(e.problems.is_empty(), "{:?}", e.problems);
        let (hi, _) = e.mapping.get(Tier::Deep, Level::High).unwrap();
        assert_eq!(hi.effort.as_deref(), Some("ultra"));
    }

    #[test]
    fn a_bad_provider_file_is_reported_and_ignored_whole() {
        let d = dir_with(Some((
            "claude.toml",
            "[deep]\nhigh = { model = \"opus\", effort = \"ultra\" }\nlow = { model = \"fine\" }\n",
        )));
        let e = effective(d.path(), Provider::Claude, "");
        assert!(
            e.problems[0].contains("`ultra`") && e.problems[0].contains("built-in mapping is used")
        );
        assert_eq!(e.mapping, Mapping::builtin("claude"));
        // Codex's file is a different file, and its efforts are its own.
        let e = effective(d.path(), Provider::Codex, "");
        assert!(e.problems.is_empty());
    }

    #[test]
    fn a_bad_project_entry_is_dropped_alone() {
        let d = dir_with(None);
        let e = effective(
            d.path(),
            Provider::Codex,
            "[provider.codex.deep]\nlow = { effort = \"minimal\" }\nhigh = { effort = \"low\" }\n",
        );
        assert_eq!(e.problems.len(), 1);
        assert_eq!(
            e.mapping.entry(Tier::Deep, Level::Low).effort.as_deref(),
            Some("low"),
            "built-in stays"
        );
        assert_eq!(
            e.mapping.get(Tier::Deep, Level::High).unwrap().1,
            MapSource::ProjectFile
        );
    }

    #[test]
    fn diagnose_builtin_is_opus_at_medium_for_claude_and_the_cli_model_for_codex() {
        let d = dir_with(None);
        let e = effective(d.path(), Provider::Claude, "");
        let (en, src) = diagnose_entry(&e, Provider::Claude, (None, None));
        assert_eq!(
            (en.model.as_deref(), en.effort.as_deref(), src),
            (Some("opus"), Some("medium"), MapSource::Builtin)
        );
        let e = effective(d.path(), Provider::Codex, "");
        let (en, _) = diagnose_entry(&e, Provider::Codex, (None, None));
        assert_eq!((en.model, en.effort.as_deref()), (None, Some("high")));
    }

    #[test]
    fn diagnose_effort_comes_from_the_project_then_the_provider_file_then_the_builtin() {
        let d = dir_with(Some((
            "claude.toml",
            "[diagnose]\nmodel = \"filemodel\"\neffort = \"high\"\n",
        )));
        let e = effective(d.path(), Provider::Claude, "");
        assert!(e.problems.is_empty(), "{:?}", e.problems);
        let (en, src) = diagnose_entry(&e, Provider::Claude, (None, None));
        assert_eq!(
            (en.model.as_deref(), en.effort.as_deref(), src),
            (Some("filemodel"), Some("high"), MapSource::ProviderFile)
        );
        let (en, src) = diagnose_entry(&e, Provider::Claude, (None, Some("low".into())));
        assert_eq!(
            (en.model.as_deref(), en.effort.as_deref(), src),
            (Some("filemodel"), Some("low"), MapSource::ProjectFile)
        );
    }

    #[test]
    fn diagnose_bad_effort_in_the_provider_file_is_reported_and_the_builtin_stays() {
        let d = dir_with(Some(("claude.toml", "[diagnose]\neffort = \"ultra\"\n")));
        let e = effective(d.path(), Provider::Claude, "");
        assert!(e.problems[0].contains("`ultra`"), "{:?}", e.problems);
        let (en, src) = diagnose_entry(&e, Provider::Claude, (None, None));
        assert_eq!(
            (en.model.as_deref(), en.effort.as_deref(), src),
            (Some("opus"), Some("medium"), MapSource::Builtin)
        );
    }

    #[test]
    fn set_cell_keeps_comments_and_other_cells() {
        let efforts = effort_levels(Provider::Claude);
        let text = "# mine\n[deep]\nhigh = { model = \"opus\", effort = \"high\" } # keep\nlow = { model = \"o2\" }\n";
        let new = set_cell(text, &efforts, "deep", "low", "sonnet", None).unwrap();
        assert!(new.contains("# mine") && new.contains("# keep"), "{new}");
        assert!(new.contains("high = { model = \"opus\", effort = \"high\" }"));
        assert!(new.contains("low = { model = \"sonnet\" }"), "{new}");
        let new = set_cell(&new, &efforts, "light", "low", "haiku", Some("low")).unwrap();
        assert!(new.contains("[light]"), "{new}");
        let back = set_cell(&new, &efforts, "light", "low", "", None).unwrap();
        assert!(
            !back.contains("[light]") && back.contains("# keep"),
            "{back}"
        );
        assert!(set_cell(text, &efforts, "deep", "low", "x", Some("ultra")).is_err());
    }
}
