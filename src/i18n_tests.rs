use super::*;

#[test]
fn catalogs_have_the_same_messages_and_variables() {
    assert_eq!(translations().check(), Vec::<String>::new());
}
