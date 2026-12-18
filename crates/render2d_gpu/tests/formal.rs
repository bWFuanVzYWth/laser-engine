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
    for (case, claim) in [
        ("reject_prefix", "assert(rank"),
        ("reject_stamp", "assert(hit)"),
    ] {
        args.extend(["--cfg", case]);
        let text = verification::check(&args, true);
        assert!(text.contains(claim), "{text}");
        args.truncate(args.len() - 2);
    }
}
