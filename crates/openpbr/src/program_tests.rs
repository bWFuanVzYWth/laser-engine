use super::*;

#[test]
fn programs_follow_the_capability_order() {
    let first = [1, 2];
    let second = [3];
    let variants = ProgramSet::bind([2, 1, 2], |key| {
        if key == 1 {
            Some(first.as_slice())
        } else {
            Some(second.as_slice())
        }
    })
    .unwrap();
    assert_eq!(variants.plan().bindings(), &[1, 0, 1]);
    assert_eq!(variants.artifacts(), &[first.as_slice(), second.as_slice()]);
}

#[test]
fn missing_program_rejects_the_whole_set() {
    let result = ProgramSet::bind([1, 2], |key| (key == 1).then_some(b"first".as_slice()));
    assert!(matches!(result, Err(Error::Missing { index: 1 })));
}

#[test]
fn different_precompiled_variants_have_different_code() {
    let first = ProgramSet::bind([1], |_| Some(b"first".as_slice())).unwrap();
    let second = ProgramSet::bind([1], |_| Some(b"second".as_slice())).unwrap();
    assert!(!first.same_code(&second));
}
