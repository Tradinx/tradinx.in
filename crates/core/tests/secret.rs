use tradinx_core::Secret;

#[test]
fn a_secret_prints_as_stars() {
    let secret = Secret::new("hunter2");

    assert_eq!(format!("{secret:?}"), "***");
    assert_eq!(format!("{:?}", Some(secret.clone())), "Some(***)");
    assert_eq!(secret.expose(), "hunter2");
}
