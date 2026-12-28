use super::*;
use crate::desktop::tests::{FakeCore, FakeReply};

/// The reply to a first try is lost as Core closes for the pause. What the
/// next one meets says nothing of that first try.
#[test]
fn a_document_added_again_while_the_home_moves_may_have_been_added_before() {
    let core = FakeCore::start("add-moving");
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("Report.html");
    std::fs::write(&path, "<p>Added while the home moves</p>").unwrap();
    let add = || add_document(&core.connection(), &path).unwrap_err();
    core.enqueue("POST", "/api/documents", FakeReply::raw(200, "{}"));
    add();
    core.set_away(true);
    let said = add();
    assert!(said.contains("isn\u{2019}t known"), "{said}");
}
