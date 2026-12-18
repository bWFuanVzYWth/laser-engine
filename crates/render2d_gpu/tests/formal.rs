#[path = "../../../tools/verification.rs"]
mod verification;
#[test]
#[ignore = "requires pinned Verus"]
fn layout_and_compaction() {
    verification::version();
    let mut args = vec![
        "--edition=2024",
        "--no-cheating",
        "--crate-type",
        "lib",
        "verify/layout.rs",
    ];
    verification::check(&args, false);
    args.extend(["--cfg", "reject_prefix"]);
    let text = verification::check(&args, true);
    assert!(text.contains("assert(rank"), "{text}");
}
