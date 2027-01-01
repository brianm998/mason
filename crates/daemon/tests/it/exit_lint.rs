// SPDX-License-Identifier: GPL-3.0-or-later

//! The table of static text checks (`docs/exit-scripts/lint.toml`, #2883) and its tests.
//!
//! One test per row (`exit_lint::<id>`), the table read from the base (`MASON_GATES` when set) and
//! the files from the tree. Further tests mutate a copy of the matched files for every row and
//! check that the row fails.

use mason_daemon::protect::glob;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Contain(String),
    NotContain(String),
    Exists,
}

#[derive(Clone, Debug)]
struct Row {
    id: String,
    glob: String,
    kind: Kind,
    regex: bool,
    mutate: Option<String>,
}

const KEYS: &[&str] = &[
    "id",
    "glob",
    "reason",
    "must_contain",
    "must_not_contain",
    "file_exists",
    "regex",
    "mutate",
];

fn parse(text: &str) -> Result<Vec<Row>, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("not TOML: {e}"))?;
    let rows = doc
        .get("row")
        .and_then(|r| r.as_array_of_tables())
        .ok_or("no [[row]] tables")?;
    let mut out: Vec<Row> = Vec::new();
    for t in rows {
        let s = |k: &str| t.get(k).and_then(|v| v.as_str()).map(str::to_string);
        let id = s("id").ok_or("a row has no id")?;
        for (k, _) in t.iter() {
            if !KEYS.contains(&k) {
                return Err(format!("{id}: unknown key {k}"));
            }
        }
        let glob = s("glob").ok_or(format!("{id}: no glob"))?;
        if s("reason").is_none_or(|r| r.trim().is_empty()) {
            return Err(format!("{id}: no reason"));
        }
        let mut kinds = Vec::new();
        if let Some(v) = s("must_contain") {
            kinds.push(Kind::Contain(v));
        }
        if let Some(v) = s("must_not_contain") {
            kinds.push(Kind::NotContain(v));
        }
        if t.get("file_exists").and_then(|v| v.as_bool()) == Some(true) {
            kinds.push(Kind::Exists);
        }
        if kinds.len() != 1 {
            return Err(format!(
                "{id}: needs exactly one of must_contain, must_not_contain, file_exists"
            ));
        }
        if out.iter().any(|r| r.id == id) {
            return Err(format!("{id}: duplicate id"));
        }
        let regex = t.get("regex").and_then(|v| v.as_bool()).unwrap_or(false);
        out.push(Row {
            id,
            glob,
            kind: kinds.remove(0),
            regex,
            mutate: s("mutate"),
        });
    }
    if out.is_empty() {
        return Err("no rows".into());
    }
    Ok(out)
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The table: from the base (`gates`, the value of MASON_GATES) when given, else the tree's.
fn load_table(gates: Option<&Path>, tree: &Path) -> Result<Vec<Row>, String> {
    let base = gates.unwrap_or(tree);
    let p = base.join("docs/exit-scripts/lint.toml");
    let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    parse(&text)
}

fn table() -> Vec<Row> {
    let gates = std::env::var_os("MASON_GATES").map(PathBuf::from);
    load_table(gates.as_deref(), &repo_root()).unwrap()
}

fn walk(dir: &Path, rel: &str, pat: &str, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let r = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        let p = e.path();
        if p.is_dir() {
            if name != ".git" && name != "target" {
                walk(&p, &r, pat, out);
            }
        } else if glob(pat, &r) {
            out.push(r);
        }
    }
}

/// Repository-relative paths under `root` matching `pat`, sorted.
fn matched(root: &Path, pat: &str) -> Vec<String> {
    let mut prefix = Vec::new();
    for seg in pat.split('/') {
        if seg.contains(['*', '?']) {
            break;
        }
        prefix.push(seg);
    }
    let mut out = Vec::new();
    if prefix.len() == pat.split('/').count() {
        if root.join(pat).is_file() {
            out.push(pat.to_string());
        }
    } else {
        walk(
            &root.join(prefix.join("/")),
            &prefix.join("/"),
            pat,
            &mut out,
        );
    }
    out.sort();
    out
}

fn has(row: &Row, needle: &str, text: &str) -> bool {
    if row.regex {
        regex::Regex::new(needle).unwrap().is_match(text)
    } else {
        text.contains(needle)
    }
}

fn check(row: &Row, root: &Path) -> Result<(), String> {
    let files = matched(root, &row.glob);
    if files.is_empty() {
        return Err(format!("{}: glob {} matches no file", row.id, row.glob));
    }
    let texts: Vec<(String, String)> = files
        .iter()
        .map(|f| {
            let t = std::fs::read_to_string(root.join(f)).unwrap_or_default();
            (f.clone(), t)
        })
        .collect();
    match &row.kind {
        Kind::Exists => Ok(()),
        Kind::Contain(n) => {
            if texts.iter().any(|(_, t)| has(row, n, t)) {
                Ok(())
            } else {
                Err(format!("{}: none of {files:?} contains {n:?}", row.id))
            }
        }
        Kind::NotContain(n) => match texts.iter().find(|(_, t)| has(row, n, t)) {
            Some((f, _)) => Err(format!("{}: {f} contains {n:?}", row.id)),
            None => Ok(()),
        },
    }
}

fn run_row(id: &str) {
    let rows = table();
    let row = rows
        .iter()
        .find(|r| r.id == id)
        .unwrap_or_else(|| panic!("row {id} is not in the table"));
    if let Err(e) = check(row, &repo_root()) {
        panic!("{e}");
    }
}

/// One test per row. `listed_rows_are_the_tables_rows` keeps this list and the table equal.
macro_rules! rows {
    ($($id:ident),* $(,)?) => {
        const LISTED: &[&str] = &[$(stringify!($id)),*];
        $(#[test] fn $id() { run_row(stringify!($id)); })*
    };
}

rows!(
    pages_configure_pages_pinned,
    pages_release_does_not_deploy_from_the_tag,
    pages_release_redeploys_from_develop,
    ios_testflight_no_event_name,
    wait_share_default,
    thermal_default_die_limit,
    thermal_reads_smc,
    landing_fast_tier_not_ignored,
    landing_fast_tier_no_2s_window,
    pay_cancelled_in_suites,
    selfguard_textconv_test,
    landing_window_10m,
    test_step_shards_eight,
    test_step_shard_command,
    test_shard_script_exists,
    s1001_pub_fn_summary_sentence,
    s1001_fn_fold_for_speech,
    s1001_summarize_from,
    s1015_lib_of_modules_by_name_scan,
    s1015_by_the_coverage_map_of,
    s1026_only_in_compose,
    s1026_conformance_check_expected_root_expected_actual,
    s1026_settled_is_a_signal_not_a,
    s1026_applied_up_to,
    s1026_val_unmoved_model_demo,
    s1039_unset_mason_exit_shard,
    s1053_item,
    s1053_add_project,
    s1053_testtag_add_project_dialog,
    s1053_add_project_2,
    s1053_add_project_addproject_addproject,
    s1068_val_covered_model_lastviewseq_seq,
    s1068_val_reached_model_lastseq,
    s1068_demo_views_3,
    s1068_60_000,
    s1081_fn_reached,
    s1081_did_not_reach_the_daemon_s,
    s1086_adhoc_exit_start_9960,
    s1086_ceiling_is_9999,
    s1102_counts_1_total_40,
    s1102_total_source_expected,
    s1104_covered_model_lastviewseq_seq,
    s1104_settle_quiet_exit_views_at,
    s1104_quiet_ticks,
    s1188_status_begin_end,
    s1188_stage_notes,
    s1188_n_0_2_docs_images_readme,
    s1225_fn_off_machine_until_placed,
    s1225_stays_off_for,
    s1225_fn_stays_off_for,
    s127_docs_images_readme_banner_png,
    s129_fn_llm_holders,
    s129_llm_holders,
    s1365_floor,
    s1365_fn_recording_github,
    s1431_chk_m_proposals_grep_q_review,
    s1431_grep_q_something_feels_slow_refused,
    s1431_grep_q_unknown_metric_refused,
    s1431_something_feels_slow_morale_is_low,
    s1431_rule_review,
    s1431_n_refused,
    s1482_grep_v_mason_exit_time,
    s1483_grep_v_mason_exit_time_grep,
    s1556_fn_split_not_run,
    s1556_delete_from_flaky_where_test_like,
    s1569_stuck_host_guidance,
    s1569_for_a_hung_step_use,
    s1576_c_network_backoff_vec_duration_from,
    s1576_network_backoff_10_30_90,
    s1576_pre_receive,
    s1576_scratch_new,
    s1576_network_backoff,
    s1576_pre_receive_2,
    s1576_scratch_new_2,
    s1576_network_backoff_2,
    s1576_pre_receive_3,
    s1576_scratch_new_3,
    s1576_network_backoff_3,
    s1576_pre_receive_4,
    s1576_scratch_new_4,
    s1576_network_backoff_4,
    s1576_pre_receive_5,
    s1576_scratch_new_5,
    s1576_network_backoff_5,
    s1576_pre_receive_6,
    s1576_scratch_new_6,
    s1576_network_backoff_6,
    s1646_check_names,
    s1654_docs_releases_md,
    s1654_train,
    s1654_build,
    s1654_build_number,
    s1654_version,
    s1654_draft,
    s1654_public,
    s1654_superseded,
    s1654_discarded,
    s1654_failed,
    s1654_ready,
    s1654_failed_before_upload,
    s1654_failed_after_upload,
    s1654_unconfirmed,
    s1654_cancelled,
    s1654_releasable,
    s1654_gate,
    s1654_bump,
    s1654_push,
    s1654_destinations,
    s1654_visibility,
    s1654_outcome,
    s1654_c1,
    s1654_c2,
    s1654_c3,
    s1654_c4,
    s1654_c5,
    s1654_c6,
    s1654_c7,
    s1654_c8,
    s1654_c9,
    s1654_c10,
    s1654_c11,
    s1654_c12,
    s1654_c13,
    s1654_c14,
    s1654_c15,
    s1654_c_1_6_9_2_9,
    s1734_suite_selects_by_change_who_task,
    s1809_crate_statetools_attach_contract_d,
    s1809_crate_statetools_attach_contract_d_2,
    s1809_crate_statetools_attach_contract_d_3,
    s1822_stop_leftovers,
    s2046_branch_refusals,
    s2177_data_object_landed,
    s2177_viewkind_landed,
    s2177_fun_landedpage,
    s2177_fun_bandlabelrect,
    s2189_val_scales_listof_0_75_1,
    s2189_graph_rotate,
    s2197_suite_cargo_workspace_n_n_n,
    s2198_ci_jobs_6,
    s2202_kinds_len_0_9,
    s2202_variants_without_sample,
    s2203_pub_fn_only_new_own_files,
    s2203_only_new_stage_exit_files_changed,
    s2203_mason_it_modules_it_modules,
    s2209_answer_false,
    s2209_would_answer,
    s2209_off_by_default,
    s2278_mason_it_modules_it_modules,
    s2279_fn_a_landed_fix_puts_the,
    s2279_fn_flakes_before_a_landed_fix,
    s231_fetching_the_remote,
    s2312_split_delta,
    s2312_fn_verify_split_delta,
    s2312_pub_fn_narrow_for_split_delta,
    s2315_val_kind_string,
    s2315_dashpatheffect,
    s2315_dashpatheffect_2,
    s2340_mason_lan_doctor_json,
    s2340_lan_doctor,
    s2340_lan_doctor_get_crate_lan_doctor,
    s2340_pub_async_fn_doctor,
    s2340_include_concat_env_out_dir_daemon,
    s2340_daemon_mods,
    s2340_lan_doctor_2,
    s2347_pinned_pubkey_rw_a_za_z0,
    s2365_navbutton_add_project,
    s2365_navbutton_newprojectwords_pickerentry_new_projec,
    s2365_navbutton_newprojectwords_addexistingbutton_add,
    s2365_navbutton_newprojectwords_newprojectbutton_new_p,
    s2365_addexistingbutton_add_existing_project,
    s2365_newprojectbutton_new_project,
    s2373_feature_phone_tab_layout,
    s2373_feature_pad_split_layout,
    s2373_feature_phone_landscape_split,
    s2373_feature_phone_compact_pages,
    s2373_feature_phone_chats_screen,
    s2373_feature_phone_task_page,
    s2373_feature_pad_keyboard_pointer,
    s2373_feature_pad_release_actions,
    s2373_ipad_tab_layout,
    s2373_ipad_landscape_split,
    s2373_ipad_compact_pages,
    s2373_ipad_chats_screen,
    s2373_ipad_task_page,
    s2373_phone_split_layout,
    s2373_phone_keyboard_pointer,
    s2373_phone_release_actions,
    s2376_owner_action_card,
    s2376_fun_codebox,
    s2376_codebox,
    s2376_codebox_2,
    s2376_owneraction_tasktext,
    s2376_feature_owner_action_cards,
    s2378_filtercheck_resolve,
    s2394_taskgraphstripview,
    s2394_taskgraphstripview_2,
    s2394_minitaskgraph_model,
    s2394_internal_fun_minitaskgraph_n_n_n,
    s2394_internal_fun_minitaskgraph_n_n_n_2,
    s2402_already_hold_these_values,
    s2411_known_red_max,
    s2411_known_red_max_2,
    s2411_first_error,
    s2411_known_red_ceiling,
    s2411_known_red_14,
    s2414_tokio_test,
    s2414_removed_exit_check,
    s2414_no_renames,
    s2414_weakening_scan_advisory,
    s2415_pub_fn_pin_early_checked,
    s2415_pub_fn_pin_single,
    s2415_plan_pin_single,
    s2416_fn_not_run_only,
    s2416_fn_is_exit_runner,
    s2416_fn_estimate_serial_s,
    s2416_suite_exit_scripts_landing_n_n,
    s2469_stale_ms,
    s2469_stuck_min_ms,
    s2490_id_rustsec_2026_0620,
    s2490_id_rustsec_id_rustsec,
    s2513_id_id,
    s2513_id_rustsec_2026_0620_reason,
    s2513_channel,
    s2513_channel_nightly,
    s2535_graphstrip,
    s2535_taskgraphstrip,
    s2535_minitaskgraph,
    s2561_feature_standing_approval_n_n_n,
    s2561_fun_setstandingapproval,
    s2561_fun_clearstandingapproval,
    s2561_settings_approvals,
    s2561_detail_task_always_allow,
    s2561_settings_approvals_grant_project_off,
    s2561_section_approvals,
    s2580_feature_needs_you_question_list_n,
    s2580_feature_needs_you_question_list_n_2,
    s2580_fun_needsyoulist,
    s2580_fun_needsyouquestions,
    s2580_needs_attention_needsyoulist_model,
    s2620_pub_fn_prune_selection,
    s2620_quick_check,
    s2620_prune_backups,
    s2620_fn_quick_check,
    s2621_storeerror_full,
    s2621_full_probe_interval_ms,
    s2621_replay_after_a_failed_append,
    s2625_pub_fn_sweep_remote,
    s2625_pub_fn_run_ref_records,
    s2625_data_dir_join_checks,
    s2628_main,
    s2628_enforced_by,
    s2633_export_fails,
    s2633_cloud_signing_permission_error,
    s2633_no_profiles_for,
    s2656_t_n_t_7_delete_t,
    s268_windows_e2e,
    s2754_xcode_version_27_2,
    s2754_xcode_xcode_version_app,
    s2754_show_sdk_version,
    s2754_itms_90725,
    s2754_error_built_with_the_iphoneos,
    s2760_fn_base_moved_only_by_early,
    s2760_the_base_moved_only_by,
    s2776_skipped,
    s2776_stacked_forced_or_an_older_daemon,
    s2780_minimal,
    s2802_covers_the_forced_whole_every_run,
    s2814_set_epoch,
    s2814_lease_close_external,
    s2814_stale_epoch,
    s2843_crates_daemon_src_suites,
    s2848_fun_needsyouquestions_n_n_n_owner,
    s2848_needs_you_open_checklist,
    s2848_feature_owner_action_needs_you_n,
    s2892_no_newer_build_is_known_yet,
    s2903_check_once,
    s2924_hostscontent_model,
    s2924_hostssection_model,
    s2924_taskcard,
    s2924_hosts_cards,
    s2924_hosts_card,
    s2924_fun_cards,
    s2924_feature_home_hosts_n_n_n,
    s3029_home_needs_you,
    s3029_home_open_landing,
    s3029_hosts_card,
    s3029_active_models,
    s3029_private_fun_usagepage_n_n_n,
    s3029_feature_home_needs_you_button_n,
    s3029_feature_home_landing_preview_n_n,
    s3029_feature_home_hosts_n_n_n,
    s3068_review_found_change_head,
    s3068_crate_trustreview_judge,
    s3068_crate_trustreview_judge_2,
    s3070_graph_groups,
    s3070_graph_layout,
    s3070_graph_group,
    s3070_feature_task_graph_board_n_n,
    s313_return_windows_free_memory_mb,
    s313_drop_first,
    s317_failed_on_all_2_runs_alpha,
    s317_compile_jobs_1,
    s470_warning,
    s470_group_testflight,
    s470_ios_provision_profile_base64,
    s470_string_manual_string,
    s470_allowprovisioningupdates,
    s470_make_ios,
    s474_profile_dev,
    s474_profile_dev_n_n_n_n,
    s474_profile_dev_package_n_n_n,
    s476_suite_skip_green,
    s489_prune_task_objects,
    s502_syspolicyd_max_pct,
    s525_self_queued,
    s525_signoff,
    s554_waits_holders,
    s556_mason_project_reload,
    s556_mason_project_reload_2,
    s556_do_not_n_kickstart,
    s556_kickstart_kickstart,
    s592_failed_scripts,
    s592_exit_fail_n,
    s592_tot_best_wt_i,
    s592_owner_i_si,
    s597_test_it_apns,
    s597_test_apns_limits,
    s604_exit_fail,
    s629_s469_real_sh,
    s630_unset_mason_exit_shard,
    s637_mason_no_gui_1_bash_scripts,
    s640_median,
    s640_sleep_3_n_3_13_n,
    s671_pass_regex_test_ok_0_9,
    s671_ere_pass,
    s671_grep_eq_pass,
    s714_timeout_minutes_30,
    s718_unset_mason_exit_shard,
    s735_table_remote_runs,
    s735_would_clash_with_the_git_remote,
    s745_b,
    s745_b_2,
    s747_moving_usize,
    s753_checked_mul,
    s774_logs_named_w_s_data_dir,
    s774_try_wait_for_exact_what_900,
    s775_fn_two_changes_that_merge_cleanly,
    s775_fn_two_changes_that_merge_cleanly_2,
    s796_tier_place,
    s802_floor_where,
    s849_exit_scripts_n_n_s_timeout,
    s849_mason_exit_script_limit_s_workflow,
    s849_s_0_9_0_9_n,
    s883_take_when_granted_d_id_other,
    s885_github_workflows_mason_run_yml,
    s899_fn_source_n_n_0_12,
    s901_steps,
    s901_grep_name,
    s901_hold_err,
    s901_hold_rc,
    s901_hold_err_2,
    s901_hold_rc_2,
    s901_kill_0_holder_fail_the_held,
    s901_kill_0_holder_fail_the_held_2,
    s934_forget_whole_total,
    s946_does_not_build_first_cause,
    s948_contention_not_the_change_s_fault,
    s989_spawn_red_watch,
    s989_redwatch_alerts,
    s989_take_red_notes,
    s435_mason_section,
    s435_mason_section_2,
    s435_tiledoubleclicked,
    s435_tiledoubleclicked_2,
    s435_chevron_right,
    s435_section_open,
    s435_section_open_2,
    s435_section_open_3,
    s435_testsectionurlsroundtriptotheirpages,
    s435_sectionurlsroundtriptotheirpages,
);

#[test]
fn listed_rows_are_the_tables_rows() {
    let ids: Vec<String> = table().into_iter().map(|r| r.id).collect();
    let mut listed: Vec<String> = LISTED.iter().map(|s| s.to_string()).collect();
    let mut have = ids.clone();
    listed.sort();
    have.sort();
    assert_eq!(
        listed, have,
        "add a row's id to the rows! list (and the reverse)"
    );
}

fn mutate_file(row: &Row, path: &Path) {
    match &row.kind {
        Kind::Exists => std::fs::remove_file(path).unwrap(),
        Kind::Contain(n) => {
            // A file that is not text holds no string for `check`, so there is nothing to remove.
            let Ok(t) = std::fs::read_to_string(path) else {
                return;
            };
            let t = if row.regex {
                regex::Regex::new(n)
                    .unwrap()
                    .replace_all(&t, "")
                    .into_owned()
            } else {
                t.replace(n.as_str(), "")
            };
            std::fs::write(path, t).unwrap();
        }
        Kind::NotContain(n) => {
            // A glob can take in images; `check` reads only text, so append to text alone.
            let Ok(mut t) = std::fs::read_to_string(path) else {
                return;
            };
            t.push('\n');
            t.push_str(row.mutate.as_deref().unwrap_or(n));
            t.push('\n');
            std::fs::write(path, t).unwrap();
        }
    }
}

fn copy_matched(rows: &[Row], from: &Path, to: &Path) {
    for r in rows {
        for f in matched(from, &r.glob) {
            let dst = to.join(&f);
            std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
            std::fs::copy(from.join(&f), dst).unwrap();
        }
    }
}

#[test]
fn every_lint_row_fails_when_its_text_is_removed() {
    let rows = table();
    let copy = tempfile::tempdir().unwrap();
    copy_matched(&rows, &repo_root(), copy.path());
    for r in &rows {
        check(r, copy.path()).unwrap_or_else(|e| panic!("the copy must pass first: {e}"));
    }
    for row in &rows {
        let files = matched(copy.path(), &row.glob);
        let saved: Vec<(PathBuf, Vec<u8>)> = files
            .iter()
            .map(|f| {
                let p = copy.path().join(f);
                (p.clone(), std::fs::read(&p).unwrap())
            })
            .collect();
        for f in &files {
            mutate_file(row, &copy.path().join(f));
        }
        for other in &rows {
            // A row on none of the mutated files cannot have changed; checking it would make
            // this test quadratic in the size of the table.
            if !files.iter().any(|f| glob(&other.glob, f)) {
                continue;
            }
            let res = check(other, copy.path());
            if other.id == row.id {
                assert!(res.is_err(), "breaking {} left it green", row.id);
            }
        }
        for (p, bytes) in saved {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }
        let restored = check(row, copy.path());
        assert!(
            restored.is_ok(),
            "restoring {} left it red: {restored:?}",
            row.id
        );
    }
}

#[test]
fn a_row_whose_glob_matches_no_file_fails() {
    let empty = tempfile::tempdir().unwrap();
    for r in table() {
        assert!(
            check(&r, empty.path()).is_err(),
            "{} passed on no files",
            r.id
        );
    }
    let moved = parse(
        "[[row]]\nid = \"x\"\nglob = \"no/such/**\"\nmust_not_contain = \"a\"\nreason = \"r\"\n",
    )
    .unwrap();
    assert!(check(&moved[0], &repo_root())
        .unwrap_err()
        .contains("matches no file"));
}

#[test]
fn a_malformed_table_is_rejected() {
    let ok = "id = \"a\"\nglob = \"g\"\nreason = \"r\"\n";
    let bad = [
        format!("[[row]]\n{ok}"),
        format!("[[row]]\n{ok}must_contain = \"a\"\nmust_not_contain = \"b\"\n"),
        format!("[[row]]\n{ok}must_contain = \"a\"\nfile_exists = true\n"),
        format!("[[row]]\n{ok}must_not_contain = \"a\"\nfile_exists = true\n"),
        "[[row]]\nid = \"a\"\nglob = \"g\"\nmust_contain = \"a\"\n".to_string(),
        format!("[[row]]\n{ok}must_contain = \"a\"\nbogus = 1\n"),
        format!("[[row]]\n{ok}must_contain = \"a\"\n[[row]]\n{ok}must_contain = \"a\"\n"),
    ];
    for b in &bad {
        assert!(parse(b).is_err(), "accepted: {b}");
    }
    assert!(parse(&format!("[[row]]\n{ok}must_contain = \"a\"\n")).is_ok());
    assert!(parse(&format!("[[row]]\n{ok}file_exists = true\n")).is_ok());
}

#[test]
fn the_base_table_decides_when_it_differs_from_the_trees() {
    let tree = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    for (d, id) in [(&tree, "from_tree"), (&base, "from_base")] {
        let p = d.path().join("docs/exit-scripts");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(
            p.join("lint.toml"),
            format!("[[row]]\nid = \"{id}\"\nglob = \"g\"\nfile_exists = true\nreason = \"r\"\n"),
        )
        .unwrap();
    }
    let with = load_table(Some(base.path()), tree.path()).unwrap();
    assert_eq!(with[0].id, "from_base");
    let without = load_table(None, tree.path()).unwrap();
    assert_eq!(without[0].id, "from_tree");
}
