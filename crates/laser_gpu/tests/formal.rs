#[path = "../../../tools/verification.rs"]
mod verification;

#[test]
#[ignore = "requires pinned Verus"]
fn gpu_contracts() {
    verification::suite(
        "verify/kernel.rs",
        &[
            ("reject_publish", "assert(early)"),
            ("reject_capacity", "assert(accepted)"),
        ],
    );
}
