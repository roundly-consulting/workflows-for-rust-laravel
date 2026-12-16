//! The crate follows the package rules.

const DIR: &str = env!("CARGO_MANIFEST_DIR");

#[test]
fn runtime_dependencies_follow_the_policy() {
    // Named exceptions (plan D9/D10): `rsa` through crypto (key generation only), and `image`
    // with its `simd-adler32` through the optional forms bridge (forms → media-library).
    testing_for_rust_laravel::deps::assert_runtime_deps_allowed(
        DIR,
        &["sha3", "async-trait", "image", "rsa", "p384", "p521", "simd-adler32"],
    );
}

#[test]
fn the_manifest_keeps_the_package_rules() {
    testing_for_rust_laravel::manifest::assert_manifest_conforms(DIR);
}

#[test]
fn every_language_has_the_same_lines() {
    testing_for_rust_laravel::lang::assert_locales_match(DIR, &["en", "sk"]);
}

#[test]
fn the_manager_reaches_every_action() {
    testing_for_rust_laravel::api::assert_manager_reaches_every_action(DIR, 27);
}

// Outside a running application the API answers an error instead of panicking.
#[tokio::test]
async fn the_api_outside_an_app_is_an_error() {
    let workflows = workflows_for_rust_laravel::workflows().await;
    assert!(workflows.api().wake(None).await.is_err());
    assert!(workflows.api().prune().await.is_err());
}
