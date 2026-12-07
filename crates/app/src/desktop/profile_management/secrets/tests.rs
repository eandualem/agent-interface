use super::*;

#[test]
fn a_refusal_because_the_service_changed_says_so_on_both_paths() {
    for error in [Error::BindingRequired, Error::BindingMismatch] {
        assert_eq!(outcome(Err(AddError::Connection(error))), CHANGED);
        assert_eq!(
            listed(Err(AddError::Connection(error))),
            List::Unavailable(CHANGED.into())
        );
    }
    assert_eq!(
        CHANGED,
        "This profile's service changed. Go back and open the profile again."
    );
}
