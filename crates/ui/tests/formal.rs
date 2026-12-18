#[path = "../../../tools/verification.rs"]
mod verification;
#[test]
#[ignore = "requires pinned Verus"]
fn publication() {
    verification::suite(
        "verify/publication.rs",
        &[("reject_owner", "assert(accepted)")],
    );
}
