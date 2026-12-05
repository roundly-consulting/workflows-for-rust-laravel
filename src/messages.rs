//! Translated package lines (`workflows::<file>.<key>`).

use package_toolkit_for_rust_laravel::translation;

use crate::NAMESPACE;

/// The line `workflows::<key>` with its placeholders replaced.
pub(crate) fn get(key: &str, replace: &[(&str, String)]) -> String {
    let pairs: Vec<(&str, &str)> = replace.iter().map(|(name, value)| (*name, value.as_str())).collect();
    translation::trans_with(&format!("{NAMESPACE}::{key}"), &pairs)
}
