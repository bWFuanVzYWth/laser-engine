#[path = "../../../tools/verification.rs"]
mod verification;
#[test]
#[ignore = "requires pinned Verus"]
fn layout_and_compaction() {
    verification::suite(
        "verify/layout.rs",
        &[
            ("reject_prefix", "assert(rank"),
            ("reject_stamp", "assert(hit)"),
        ],
    );
}
