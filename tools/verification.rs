//! 运行固定版本 Verus 的正式证明与上游反例。VERUS 可指定可执行文件，否则从 PATH 查找。
use std::{
    env,
    process::{Command, Output},
};

const VERSION: &str = "0.2026.10.26.d17fbd0";
pub(super) fn run(args: &[&str]) -> (Output, String) {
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

pub(super) fn check(args: &[&str], negative: bool) -> String {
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
            && (text.contains("assertion failed") || text.contains("precondition not satisfied"))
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
    text
}
pub(super) fn version() {
    let (output, version) = run(&["--version"]);
    assert!(
        output.status.success()
            && version.lines().any(|s| s
                .trim()
                .strip_prefix("Version:")
                .is_some_and(|v| v.trim() == VERSION)),
        "{version}"
    );
}

/// 无外部适配的同源内核。单独打开每个假命题，避免一个失败掩盖其他反例。
#[allow(dead_code)]
pub(super) fn suite(source: &str, cases: &[(&str, &str)]) {
    version();
    let base = [
        "--edition=2024",
        "--no-cheating",
        "--crate-type",
        "lib",
        source,
    ];
    check(&base, false);
    for &(cfg, claim) in cases {
        let mut args = base.to_vec();
        args.extend(["--cfg", cfg]);
        let text = check(&args, true);
        assert!(
            text.contains("assertion failed") && text.contains(claim),
            "{cfg}: {text}"
        );
    }
}
