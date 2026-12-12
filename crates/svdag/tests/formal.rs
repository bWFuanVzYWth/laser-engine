//! 运行固定版本 Verus 的正式证明与上游反例。VERUS 可指定可执行文件，否则从 PATH 查找。
use std::{
    env,
    process::{Command, Output},
};

const VERSION: &str = "0.2026.10.26.d17fbd0";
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
            && text.contains("assertion failed")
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
        output.status.success()
            && !text.contains("partial verification")
            && summary.is_some_and(|(ok, errors)| ok > 0 && errors == 0)
    };
    assert!(valid, "{args:?}\n{text}");
}

const CASES: &[(&str, &str, &str)] = &[
    ("node", "reject_node_mask", "reject_node_mask"),
    ("node", "reject_node_fold", "reject_node_fold"),
    ("node", "reject_pointer_dedup", "reject_pointer_dedup"),
    ("node", "reject_morton_axis", "reject_morton_axis"),
    ("node", "reject_plane_axis", "reject_plane_axis"),
    ("roots", "reject_stale_root", "identity_roundtrip"),
    ("roots", "reject_foreign_root", "foreign_rejected"),
    (
        "roots",
        "reject_root_generation_wrap",
        "saturation_preserves",
    ),
    ("storage", "reject_storage_merge", "reject_storage_merge"),
    (
        "storage",
        "reject_storage_existing_edges",
        "reject_storage_existing_edges",
    ),
    (
        "storage",
        "reject_storage_rollback",
        "reject_storage_rollback",
    ),
    (
        "canonical",
        "reject_semantic_identity",
        "reject_semantic_identity",
    ),
    (
        "write",
        "reject_cell_first_writer",
        "reject_cell_first_writer",
    ),
    ("diff", "reject_diff_old_reuse", "reject_diff_old_reuse"),
    ("diff", "reject_diff_missing_new", "reject_diff_missing_new"),
    (
        "diff",
        "reject_diff_error_output",
        "reject_diff_error_output",
    ),
    ("rc", "reject_rc_no_decrement", "reject_rc_no_decrement"),
    ("rc", "reject_rc_edge_set", "reject_rc_edge_set"),
    ("rc", "reject_rc_shared_drop", "reject_rc_shared_drop"),
    (
        "owner",
        "reject_owner_fork_alias",
        "reject_owner_fork_alias",
    ),
    (
        "owner",
        "reject_owner_shared_release",
        "reject_owner_shared_release",
    ),
    (
        "owner",
        "reject_owner_stale_read",
        "reject_owner_stale_read",
    ),
    ("owner", "reject_owner_number_reuse", "distinct_owners"),
];
/// 编译器须与 Verus 配套；由 Cargo 报告 rlib 名称，避免拾取其它版本的缓存。
fn dependencies() -> Vec<String> {
    let cache =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/svdag-verus-deps");
    let result = Command::new("cargo")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "+1.99.1",
            "build",
            "--locked",
            "--manifest-path",
            "verify/Cargo.toml",
            "--message-format=json",
            "--target-dir",
        ])
        .arg(&cache)
        .output()
        .expect("run cargo +1.99.1");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let mut args = vec![
        "-L".into(),
        format!("dependency={}", cache.join("debug/deps").display()),
    ];
    for name in ["allocator_api2", "bytemuck", "hashbrown"] {
        let path = String::from_utf8_lossy(&result.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .find(|msg| msg["reason"] == "compiler-artifact" && msg["target"]["name"] == name)
            .and_then(|msg| {
                msg["filenames"]
                    .as_array()?
                    .iter()
                    .filter_map(|p| p.as_str())
                    .find(|p| p.ends_with(".rlib"))
                    .map(str::to_owned)
            })
            .expect(name);
        args.extend(["--extern".into(), format!("{name}={path}")]);
    }
    args
}

#[test]
#[ignore = "requires pinned Verus and its Rust toolchain"]
fn verifies_kernel_and_rejects_counterexamples() {
    let (output, version) = run(&["--version"]);
    assert!(
        output.status.success()
            && version.lines().any(|s| s
                .trim()
                .strip_prefix("Version:")
                .is_some_and(|v| v.trim() == VERSION)),
        "{version}"
    );
    let dir = tempfile::tempdir().unwrap();
    let deps = dependencies();
    let mut common = vec![
        "--edition=2024",
        "--rlimit",
        "10",
        "--triggers-mode",
        "silent",
    ];
    common.extend(deps.iter().map(String::as_str));
    let mut imports = Vec::new();
    for (name, source) in [
        ("verus_std_ext", "../verus_std_ext/src/lib.rs"),
        ("svdag_table", "verify/table_adapter.rs"),
    ] {
        let vir = dir.path().join(format!("{name}.vir"));
        let lib = dir.path().join(format!("lib{name}.rlib"));
        let mut args = common.clone();
        args.extend([
            "--compile",
            "--crate-type",
            "lib",
            "--crate-name",
            name,
            "--export",
            vir.to_str().unwrap(),
            "-o",
            lib.to_str().unwrap(),
            source,
        ]);
        // 可信容器库可以只有适配契约，零证明也合法；导入时仍检查产物。
        let (output, text) = run(&args);
        assert!(
            output.status.success() && vir.is_file() && lib.is_file(),
            "{text}"
        );
        imports.extend([
            "--import".into(),
            format!("{name}={}", vir.display()),
            "--extern".into(),
            format!("{name}={}", lib.display()),
        ]);
    }
    common.extend(imports.iter().map(String::as_str));
    common.push("--no-cheating");
    let verify = |target, case: Option<(&str, &str)>| {
        let source = format!("verify/{target}.rs");
        let mut args = common.clone();
        args.push(&source);
        if let Some((cfg, function)) = case {
            args.extend(["--cfg", cfg, "--verify-root", "--verify-function", function]);
        }
        check(&args, case.is_some());
    };
    for target in [
        "node",
        "roots",
        "storage",
        "canonical",
        "write",
        "diff",
        "rc",
        "owner",
    ] {
        verify(target, None);
    }
    for &(target, cfg, function) in CASES {
        verify(target, Some((cfg, function)));
    }
}
