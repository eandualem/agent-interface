use super::*;

#[test]
fn a_moving_home_does_not_answer_for_a_file_whose_reply_was_lost() {
    let failed = |error: Error| Err(NotDropped::from(error));
    let lost = || failed(Error::Unavailable);
    let moving = || failed(Error::HomeMoving { retry_after: 30 });
    assert_eq!(after_retry(lost(), moving()), lost());
    // Any other answer is one for the file.
    assert_eq!(after_retry(lost(), Ok("/a".into())), Ok("/a".into()));
    let refused = || failed(Error::Refused(413));
    assert_eq!(after_retry(lost(), refused()), refused());
}
