#[path = "../../../tools/verification.rs"]
mod verification;
#[test]
#[ignore = "requires pinned Verus"]
fn publication() {
    verification::version();
    let mut args = vec![
        "--edition=2024",
        "--no-cheating",
        "--crate-type",
        "lib",
        "verify/publication.rs",
    ];
    verification::check(&args, false);
    args.extend(["--cfg", "reject_owner"]);
    let text = verification::check(&args, true);
    assert!(text.contains("assert(accepted)"), "{text}");
}
