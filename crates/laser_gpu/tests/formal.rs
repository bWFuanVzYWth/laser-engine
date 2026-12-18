#[path = "../../../tools/verification.rs"]
mod verification;

#[test]
#[ignore = "requires pinned Verus"]
fn gpu_contracts() {
    verification::version();
    let base = [
        "--edition=2024",
        "--no-cheating",
        "--crate-type",
        "lib",
        "verify/kernel.rs",
    ];
    verification::check(&base, false);
    for (case, claim) in [
        ("reject_publish", "assert(early)"),
        ("reject_capacity", "assert(accepted)"),
    ] {
        let mut args = base.to_vec();
        args.extend(["--cfg", case]);
        let text = verification::check(&args, true);
        assert!(text.contains(claim), "{text}");
    }
}
