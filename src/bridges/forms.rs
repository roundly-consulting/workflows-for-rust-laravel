//! The forms bridge (`forms` feature, the PHP `Bridges\Forms`): a `form` trigger validates (and
//! optionally submits) its input through the forms package.

use std::collections::BTreeMap;

use forms_for_rust_laravel::{FormsError, SubmissionInput, Submit, forms};
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use crate::error::{Result, WorkflowsError};

/// Whether the form `key` exists.
pub(crate) async fn exists(key: &str) -> bool {
    match forms().await {
        Ok(api) => api.find(key).await.is_ok(),
        Err(_) => false,
    }
}

fn errors_of(error: &FormsError) -> Option<BTreeMap<String, Vec<String>>> {
    let invalid = error.errors()?;
    let encoded = serde_json::to_value(invalid).ok()?;
    let members = encoded.get("errors").cloned().unwrap_or(encoded);
    serde_json::from_value(members).ok()
}

/// Validates `input` against the form `key` (and submits it), returning the validated values.
pub(crate) async fn validate(
    key: &str,
    input: &Map<String, Value>,
    submit: bool,
    by: Option<&ModelRef>,
) -> Result<Map<String, Value>> {
    let api = forms().await.map_err(|error| WorkflowsError::Framework(error.into()))?;
    let form = api
        .find(key)
        .await
        .map_err(|error| WorkflowsError::Framework(error.into()))?;
    let input = SubmissionInput::from_json(Value::Object(input.clone()));
    let validated = match api.validate(&form, &input).await {
        Ok(validated) => validated,
        Err(error) => {
            return Err(match errors_of(&error) {
                Some(errors) => WorkflowsError::InvalidTriggerInput { errors },
                None => WorkflowsError::Framework(error.into()),
            });
        }
    };
    let mut values = match validated.all_json() {
        Value::Object(members) => members,
        _ => Map::new(),
    };
    if submit {
        let mut submission = Submit::new(input);
        if let Some(by) = by {
            submission = submission.by(by.clone());
        }
        let result = api
            .submit(&form, submission)
            .await
            .map_err(|error| WorkflowsError::Framework(error.into()))?;
        values.insert("submission".to_owned(), Value::String(result.uuid));
    }
    Ok(values)
}
