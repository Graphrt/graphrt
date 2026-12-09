//! Secrets kept in AWS Secrets Manager, taken as environment variables of
//! `graphrt serve` (feature `secret-refs`).
//!
//! `GRAPHRT_SECRET_REFS` lists `NAME=arn:aws:secretsmanager:...[#field]`
//! entries (`graphrt deploy --target lambda --direct --secret NAME=arn...`
//! writes it). The server reads each secret once when it starts, with the
//! credentials of its own AWS identity (the Lambda execution role), and keeps
//! the value in memory only: the value is never written to the function's
//! environment or to disk. A secret that several names share (`#field`
//! picks one key of a JSON secret) is fetched once. A secret that cannot be
//! read stops the server with the name, the ARN and the reason, so a version
//! with a broken reference never serves.
//!
//! A value is read again when a new server instance starts, so a rotated
//! secret reaches the instances Lambda starts after the rotation. A deploy,
//! rollback or key change publishes a version whose instances all start
//! fresh.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use graphrt_provider_aws::auth::{ChainConfig, Clock, CredentialChain};
use graphrt_provider_aws::rest::{ApiLimits, AwsRestClient, ServiceEndpoint};
use graphrt_util::secret_refs::{SECRET_REFS_ENV, SecretRef, decode};
use serde_json::{Value, json};

use super::startup::lookup_env;
use crate::error::CliError;
use crate::setup::ServiceOptions;

/// Overrides the Secrets Manager endpoint (tests against a fake AWS), the same
/// variable `graphrt deploy` reads.
const ENDPOINT_ENV: &str = "GRAPHRT_AWS_ENDPOINT_URL";

/// Reads the secrets named by `GRAPHRT_SECRET_REFS` into the environment the
/// server hands to its workflows (`options.env_file`).
///
/// @throws CliError (failed) - a secret that is missing, unreadable or without its field
/// @throws CliError (usage) - a malformed `GRAPHRT_SECRET_REFS`
pub(super) async fn resolve(options: &mut ServiceOptions) -> Result<(), CliError> {
    let Some(text) = lookup_env(options, SECRET_REFS_ENV).filter(|text| !text.trim().is_empty()) else {
        return Ok(());
    };
    let refs = decode(&text).map_err(CliError::usage)?;
    let endpoint = lookup_env(options, ENDPOINT_ENV).filter(|value| !value.is_empty());
    let vars = options.all_vars();
    let lookup = move |name: &str| vars.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
    let chain = Arc::new(
        CredentialChain::new(ChainConfig::from_lookup(lookup), Clock::default())
            .map_err(|error| CliError::failed(format!("secrets in Secrets Manager: {error}")))?,
    );
    let mut clients: HashMap<String, AwsRestClient> = HashMap::new();
    let mut taken = Vec::with_capacity(refs.len());
    let values = fetch_all(&refs, |reference| {
        let region = reference.region().to_owned();
        let client = match clients.get(&region) {
            Some(client) => Ok(client.clone()),
            None => client_for(&chain, &region, endpoint.as_deref()).inspect(|client| {
                clients.insert(region.clone(), client.clone());
            }),
        };
        let arn = reference.arn.clone();
        async move {
            let client = client?;
            get_secret_string(&client, &arn).await
        }
    })
    .await?;
    for (reference, value) in refs.iter().zip(values) {
        // An entry of the env file wins over the process environment, as the
        // console's secrets do.
        taken.push((reference.name.clone(), value));
    }
    eprintln!(
        "  {} secret(s) read from Secrets Manager: {}",
        taken.len(),
        taken.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(", ")
    );
    options.env_file.extend(taken);
    Ok(())
}

fn client_for(chain: &Arc<CredentialChain>, region: &str, endpoint: Option<&str>) -> Result<AwsRestClient, String> {
    let mut service = ServiceEndpoint::regional("secretsmanager", region);
    if let Some(endpoint) = endpoint {
        service.base_url = endpoint.trim_end_matches('/').to_owned();
    }
    AwsRestClient::new(Arc::clone(chain), service, ApiLimits::default()).map_err(|error| error.message)
}

/// The value of every reference, in order. `get` reads the raw secret string of
/// one ARN; an ARN several references share is read once.
///
/// @throws CliError (failed) - the first reference that cannot be read
async fn fetch_all<F, Fut>(refs: &[SecretRef], mut get: F) -> Result<Vec<String>, CliError>
where
    F: FnMut(&SecretRef) -> Fut,
    Fut: Future<Output = Result<String, String>>,
{
    let mut cache: HashMap<&str, String> = HashMap::new();
    let mut values = Vec::with_capacity(refs.len());
    for reference in refs {
        let fail = |reason: String| CliError::failed(format!("secret {reference}: {reason}"));
        let raw = match cache.get(reference.arn.as_str()) {
            Some(raw) => raw.clone(),
            None => {
                let raw = get(reference).await.map_err(fail)?;
                cache.insert(reference.arn.as_str(), raw.clone());
                raw
            }
        };
        values.push(value_of(reference, &raw).map_err(fail)?);
    }
    Ok(values)
}

/// The part of the secret the reference names, never empty.
fn value_of(reference: &SecretRef, raw: &str) -> Result<String, String> {
    let value = match &reference.field {
        None => raw.to_owned(),
        Some(field) => {
            let json: Value = serde_json::from_str(raw)
                .map_err(|_| format!("has no JSON object, so `#{field}` cannot pick a key from it"))?;
            match json.get(field) {
                Some(Value::String(text)) => text.clone(),
                Some(other @ (Value::Number(_) | Value::Bool(_))) => other.to_string(),
                _ => return Err(format!("has no string key `{field}`")),
            }
        }
    };
    if value.trim().is_empty() { Err("is empty".to_owned()) } else { Ok(value) }
}

/// `GetSecretValue` of the current version, as the text the secret holds.
async fn get_secret_string(client: &AwsRestClient, arn: &str) -> Result<String, String> {
    let answer = client
        .json_11("secretsmanager.GetSecretValue", &json!({ "SecretId": arn }))
        .await
        .map_err(|error| explain(&error.message))?;
    match answer.get("SecretString").and_then(Value::as_str) {
        Some(text) => Ok(text.to_owned()),
        None if answer.get("SecretBinary").is_some() => {
            Err("is binary: store it as text (a plain string or a JSON object)".to_owned())
        }
        None => Err("answered without a value".to_owned()),
    }
}

/// An AWS error as a sentence that says what to change.
fn explain(message: &str) -> String {
    let code = message.split(" (HTTP").next().unwrap_or_default();
    if message.starts_with("aws credentials (") {
        return format!("this server has no AWS credentials ({message})");
    }
    if code.contains("ResourceNotFound") {
        return "does not exist in that account and region: check the ARN".to_owned();
    }
    if code.contains("AccessDenied") || message.contains("not authorized to perform") {
        return "this server's AWS identity (the function's role) may not read it: allow \
                secretsmanager:GetSecretValue on this ARN, and kms:Decrypt when the secret uses a customer \
                managed key"
            .to_owned();
    }
    if code.contains("InvalidRequest") && message.contains("marked for deletion") {
        return "is scheduled for deletion: restore it or point the reference at another secret".to_owned();
    }
    format!("Secrets Manager answered: {message}")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const ARN: &str = "arn:aws:secretsmanager:ap-southeast-1:123456789012:secret:app-AbCdEf";

    fn reference(name: &str, field: Option<&str>) -> SecretRef {
        SecretRef::parse(&format!("{name}={ARN}{}", field.map(|f| format!("#{f}")).unwrap_or_default())).unwrap()
    }

    #[tokio::test]
    async fn one_secret_is_read_once_for_all_its_fields() {
        let calls = AtomicUsize::new(0);
        let refs = [reference("A", Some("user")), reference("B", Some("pass")), reference("C", None)];
        let values = fetch_all(&refs, |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Ok(r#"{"user":"ann","pass":"s3cret","n":5}"#.to_owned()) }
        })
        .await
        .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(values[0], "ann");
        assert_eq!(values[1], "s3cret");
        assert!(values[2].contains("ann"));
    }

    #[tokio::test]
    async fn a_failure_names_the_variable_the_arn_and_the_reason() {
        let refs = [reference("OPENAI_API_KEY", None)];
        let error =
            fetch_all(&refs, |_| async { Err(explain("AccessDeniedException (HTTP 400): nope")) }).await.unwrap_err();
        assert!(error.message.starts_with("secret OPENAI_API_KEY (arn:aws:secretsmanager:"), "{}", error.message);
        assert!(error.message.contains("secretsmanager:GetSecretValue"), "{}", error.message);
        assert!(!error.message.contains("nope"));
    }

    #[test]
    fn fields_and_empty_values_are_checked() {
        let with_field = reference("A", Some("k"));
        assert_eq!(value_of(&with_field, r#"{"k":"v"}"#).unwrap(), "v");
        assert_eq!(value_of(&with_field, r#"{"k":7}"#).unwrap(), "7");
        assert!(value_of(&with_field, r#"{"x":"v"}"#).unwrap_err().contains("no string key `k`"));
        assert!(value_of(&with_field, "plain").unwrap_err().contains("no JSON object"));
        assert!(value_of(&reference("A", None), "  ").unwrap_err().contains("empty"));
        assert!(explain("ResourceNotFoundException (HTTP 400): x").contains("check the ARN"));
        assert!(explain("aws credentials (env): none").contains("no AWS credentials"));
    }
}
