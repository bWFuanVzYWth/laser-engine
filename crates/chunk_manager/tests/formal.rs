//! 用同一入口检查生产内核、覆盖与异步协议，并核对三个独立反例。
use std::{env, process::Command};
#[test]
#[ignore = "requires pinned Verus"]
fn verifies_planner_and_rejects_false_contracts() {
    for reject in [false, true] {
        let mut cmd = Command::new(env::var_os("VERUS").unwrap_or_else(|| "verus".into()));
        cmd.current_dir(env!("CARGO_MANIFEST_DIR")).args([
            "--edition=2024",
            "--no-cheating",
            "verify/planner.rs",
        ]);
        if reject {
            cmd.args([
                "--cfg",
                "reject_distance",
                "--cfg",
                "reject_exit",
                "--cfg",
                "reject_policy",
            ]);
        }
        let result = cmd.output().expect("run Verus");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        if reject {
            assert!(
                result.status.code() == Some(1)
                    && text.contains("assertion failed")
                    && text.contains("3 errors")
                    && text.contains("assert(distance == 0)")
                    && text.contains("assert(demand is Release)")
                    && text.contains("assert(remaining(apply(s, e)) == remaining(s))"),
                "{text}"
            );
        } else {
            assert!(
                result.status.success()
                    && text.contains("0 errors")
                    && !text.contains("partial verification"),
                "{text}"
            );
        }
    }
}
