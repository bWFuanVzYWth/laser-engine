#[path = "../../../tools/verification.rs"]
mod verification;
use verification::{check, version};
#[test]
#[ignore = "requires pinned Verus"]
fn verifies_planner_and_rejects_false_contracts() {
    version();
    let base = ["--edition=2024", "--no-cheating", "verify/planner.rs"];
    check(&base, false);
    let mut args = base.to_vec();
    args.extend([
        "--cfg",
        "reject_distance",
        "--cfg",
        "reject_exit",
        "--cfg",
        "reject_policy",
        "--cfg",
        "reject_ticket",
    ]);
    let text = check(&args, true);
    assert!(
        text.contains("4 errors")
            && text.contains("assert(second.is_ok())")
            && text.contains("assert(distance == 0)")
            && text.contains("assert(demand is Release)")
            && text.contains("assert(remaining(apply(s, e)) == remaining(s))"),
        "{text}"
    );
}
