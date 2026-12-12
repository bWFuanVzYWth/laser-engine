//! 运行固定版本 Verus 的正式证明与上游反例。VERUS 可指定可执行文件，否则从 PATH 查找。
use std::{
    env,
    process::{Command, Output},
};

const VERSION: &str = "0.2026.10.26.d17fbd0";
const TARGETS: &[(&str, &[&str])] = &[
    (
        "std_checks",
        &[
            "reject_std_count_width",
            "reject_std_empty_count",
            "reject_std_fill_value",
            "reject_std_flatten_value",
            "reject_std_simd_lane",
            "reject_std_simd_high",
        ],
    ),
    ("implementation", &[]),
    (
        "optimal::sparse::runs",
        &["reject_scan_lost_split", "reject_scan_endpoint_split"],
    ),
    ("optimal::sparse::tips", &["reject_chord_missing_unit"]),
    (
        "optimal::sparse::dense::proof",
        &[
            "reject_axis_row_bit",
            "reject_axis_zero_boundary",
            "reject_axis_overlap_boundary",
        ],
    ),
    (
        "optimal::sparse::dense",
        &["reject_axis_row_label", "reject_axis_column_overlap"],
    ),
    (
        "optimal::sparse::input_proof",
        &[
            "reject_input_valid_failure",
            "reject_input_overlap_success",
            "reject_input_raster_pixel",
            "reject_input_error_history",
        ],
    ),
    (
        "optimal::sparse::cut_proof",
        &["reject_cut_wrong_selection", "reject_cut_nonoptimal"],
    ),
    (
        "optimal::sparse::selection_proof",
        &[
            "reject_selection_lost_chord",
            "reject_selection_vertical_field",
            "reject_select_horizontal_order",
            "reject_select_vertical_projection",
        ],
    ),
    (
        "optimal::sparse::scratch_proof",
        &["reject_scratch_unprepared", "reject_scratch_initial_output"],
    ),
    (
        "optimal::sparse::scan::proof",
        &[
            "reject_scan_early_none",
            "reject_scan_next_value",
            "reject_scan_missing_boundary",
        ],
    ),
    (
        "optimal::sparse::output::negative_checks",
        &["reject_output_aos_count", "reject_output_packed_value"],
    ),
    (
        "optimal::sparse::sink::proof",
        &[
            "reject_sink_count",
            "reject_sink_error",
            "reject_sink_argument",
        ],
    ),
    (
        "optimal::graph::negative_checks",
        &[
            "reject_events_expiry",
            "reject_chord_endpoint",
            "reject_csr_degree_loss",
            "reject_csr_unused_start",
            "reject_scatter_capacity",
            "reject_scatter_prefix",
            "reject_csr_order_duplicate",
            "reject_csr_wrong_degree",
            "reject_csr_pair_loss",
            "reject_csr_source_frame",
            "reject_sweep_closed_start",
            "reject_sweep_closed_end",
            "reject_sweep_lost_chain",
            "reject_sweep_duplicate_edge",
        ],
    ),
    (
        "optimal::matching::negative_checks",
        &[
            "reject_transpose_degree",
            "reject_transpose_row_start",
            "reject_transpose_edge",
            "reject_right_order_duplicate",
        ],
    ),
    (
        "optimal::matching::proof",
        &[
            "reject_match_nonedge",
            "reject_match_occupied",
            "reject_match_flip_loss",
            "reject_match_frame",
            "reject_path_link",
            "reject_path_count",
            "reject_path_frame",
            "reject_maximum_empty",
            "reject_maximum_conflict",
            "reject_canonical_left_tie",
            "reject_canonical_extra_right",
        ],
    ),
    (
        "optimal::hk::levels_proof",
        &[
            "reject_bfs_seed",
            "reject_bfs_depth",
            "reject_bfs_missing_root",
        ],
    ),
    (
        "optimal::hk::path_proof",
        &[
            "reject_dfs_path_depth",
            "reject_dfs_root_seen",
            "reject_dw_lost_path",
            "reject_dw_lost_matching",
        ],
    ),
    (
        "geometry_optimal",
        &[
            "reject_corner_diagonal_owner",
            "reject_corner_cross_weight",
            "reject_corner_label_touch",
            "reject_corner_double_count",
            "reject_good_closed_endpoint",
            "reject_vertical_closed_count",
            "reject_lower_witness",
            "reject_scan_close_order",
        ],
    ),
    (
        "index",
        &["reject_index_out_of_bounds", "reject_index_narrowing"],
    ),
    (
        "geometry",
        &[
            "reject_shape_lod",
            "reject_shape_alignment",
            "reject_shape_bounds",
            "reject_cell_end",
            "reject_coord_end",
        ],
    ),
    (
        "fixed",
        &[
            "reject_fixed_full_push",
            "reject_fixed_clear_contents",
            "reject_fixed_truncate_growth",
        ],
    ),
    (
        "search",
        &[
            "reject_search_distance",
            "reject_search_missing_free",
            "reject_search_capacity",
            "reject_search_invalid_id",
            "reject_search_filtered_loss",
            "reject_search_filter_order",
        ],
    ),
    (
        "chord_graph",
        &["reject_mark_matched_index", "reject_uncovered_matching"],
    ),
    (
        "packed",
        &[
            "reject_packed_clear_contents",
            "reject_packed_full_push",
            "reject_packed_iter_order",
            "reject_packed_iter_length",
        ],
    ),
    (
        "partition_checks",
        &["reject_partition_overlap", "reject_partition_background"],
    ),
];

fn run(args: &[&str]) -> (Output, String) {
    let output = Command::new(env::var_os("VERUS").unwrap_or_else(|| "verus".into()))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(args)
        .output()
        .expect("install Verus or set VERUS");
    let diagnostic = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (output, diagnostic)
}

fn check(args: &[&str], negative: bool) {
    let (output, text) = run(args);
    let summary = text
        .lines()
        .find_map(|line| {
            line.strip_prefix("verification results:: ")
                .and_then(|line| line.split_once(" verified, "))
        })
        .and_then(|(ok, rest)| {
            Some((
                ok.parse::<usize>().ok()?,
                rest.split_whitespace().next()?.parse::<usize>().ok()?,
            ))
        });
    let valid = if negative {
        output.status.code() == Some(1)
            && summary.is_some_and(|(_, errors)| errors > 0)
            && ["assertion failed", "precondition not satisfied"]
                .iter()
                .any(|m| text.contains(m))
            && ![
                "resource limit",
                "rlimit exceeded",
                "timed out",
                "error[E",
                "internal compiler error",
                "panicked",
            ]
            .iter()
            .any(|m| text.contains(m))
    } else {
        output.status.success() && summary.is_some_and(|(ok, errors)| ok > 0 && errors == 0)
    };
    assert!(valid, "{args:?}\n{text}");
}

#[test]
#[ignore = "requires pinned Verus and its Rust toolchain"]
fn verifies_kernel_and_rejects_counterexamples() {
    let (output, text) = run(&["--version"]);
    assert!(
        output.status.success()
            && text.lines().any(|line| line
                .trim()
                .strip_prefix("Version:")
                .is_some_and(|v| v.trim() == VERSION)),
        "{text}"
    );
    let dir = tempfile::tempdir().unwrap();
    let artifact = |file: &str| dir.path().join(file).to_str().unwrap().to_owned();
    let vir = artifact("verus_std_ext.vir");
    let lib = artifact("libverus_std_ext.rlib");
    let common = [
        "--edition=2024",
        "--rlimit",
        "10",
        "--triggers-mode",
        "silent",
        "--num-threads",
        "3",
    ];
    let mut adapter = common.to_vec();
    adapter.extend([
        "--compile",
        "--crate-type",
        "lib",
        "--crate-name",
        "verus_std_ext",
        "--export",
        &vir,
        "-o",
        &lib,
        "../verus_std_ext/src/lib.rs",
    ]);
    check(&adapter, false);
    let import = format!("verus_std_ext={vir}");
    let external = format!("verus_std_ext={lib}");
    let target_args = |target: &str, case: Option<&str>| {
        let mut args = common.to_vec();
        args.extend(["--no-cheating", "--import", &import, "--extern", &external]);
        let source = if target == "std_checks" {
            "../verus_std_ext/verify/std_checks.rs".to_owned()
        } else {
            format!("verify/{target}.rs")
        };
        if target == "implementation" || target.starts_with("optimal::") {
            args.extend(["--crate-type", "lib", "src/lib.rs"]);
            if target.starts_with("optimal::") {
                args.extend(["--verify-only-module", target]);
            }
        } else {
            args.push(&source);
        }
        if let Some(case) = case {
            args.extend(["--cfg", case]);
        }
        check(&args, case.is_some());
    };
    let jobs: Vec<_> = TARGETS
        .iter()
        .flat_map(|&(name, cases)| {
            // 生产模块的正向证明由 implementation 统一执行。
            let positive = (!name.starts_with("optimal::")).then_some((name, None));
            positive
                .into_iter()
                .chain(cases.iter().map(move |&c| (name, Some(c))))
        })
        .collect();
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(4);
    std::thread::scope(|scope| {
        for lane in 0..workers {
            let jobs = &jobs;
            let target_args = &target_args;
            scope.spawn(move || {
                for &(name, case) in jobs.iter().skip(lane).step_by(workers) {
                    target_args(name, case);
                }
            });
        }
    });
}
