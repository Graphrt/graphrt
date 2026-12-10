//! Schedules of a direct Lambda deployment: Amazon EventBridge Scheduler calls the
//! function's `live` alias at the times the deploy names, so an agent runs without
//! anyone calling it (`graphrt deploy --direct --schedule`, see
//! `docs/deploy-direct-aws.md`).
//!
//! - **One schedule group per function** (named like the function), so listing and
//!   removing never touch another deployment's schedules, and an IAM policy can allow
//!   `schedule-group/graphrt-<team>-*` only. Groups cost nothing.
//! - **The target is the function, not its URL.** The schedule invokes the alias with a
//!   Function URL shaped event (`POST /v1/workflows/<workflow>/runs`), which the Lambda
//!   Web Adapter turns into the HTTP request the server already answers. Nothing new
//!   is exposed to the Internet and nothing runs between two fires.
//! - **The API key** travels in that event, like the function's environment holds it:
//!   whoever may read the schedule may read the function's configuration too.
//! - **No retries.** An agent that sends an email must not send it twice because a call
//!   timed out: the schedule and the function's asynchronous settings both retry zero
//!   times and drop an event older than a minute (a paused deployment).
//! - **Cost.** Scheduler bills 1 USD per million invocations (14 million a month free);
//!   a schedule that fires daily costs nothing measurable. The run itself is billed as
//!   any other Lambda run.

use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{DirectError, ErrorCode};
use crate::api::ProviderErrorKind;
use crate::auth::sigv4::uri_encode;
use crate::rest::AwsRestClient;

/// Most schedules one deployment may have (a limit of this deployer, not of AWS).
pub const MAX_SCHEDULES: usize = 20;
/// Longest `Input` of a schedule that Scheduler accepts, in bytes.
const MAX_INPUT_BYTES: usize = 8_000;
/// Longest name of a schedule (Scheduler allows 64).
const MAX_NAME_LEN: usize = 64;
/// Scheduler drops an event it could not deliver within this many seconds (its minimum).
const MAX_EVENT_AGE_SECS: u64 = 60;

/// One schedule of a deployment, as `--schedule` gives it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleSpec {
    /// Name inside the deployment: letters, digits, `-` and `_`.
    pub name: String,
    /// An EventBridge Scheduler expression: `cron(min hour day-of-month month day-of-week year)`
    /// or `rate(1 hour)`.
    pub expression: String,
    /// IANA time zone of a `cron` expression (`Asia/Jakarta`); UTC when absent.
    #[serde(default)]
    pub timezone: Option<String>,
    /// The agent's inputs for every run of this schedule.
    #[serde(default)]
    pub inputs: serde_json::Map<String, Value>,
}

impl ScheduleSpec {
    /// Reads one `--schedule` value, a JSON object.
    ///
    /// @throws DirectError(InvalidInput) - not JSON, an unknown field, or a missing name or expression
    pub fn parse(text: &str) -> Result<Self, DirectError> {
        serde_json::from_str(text).map_err(|error| {
            DirectError::invalid(format!(
                "--schedule takes a JSON object like {{\"name\":\"morning\",\"expression\":\"cron(0 9 ? * MON-FRI *)\",\
                 \"timezone\":\"Asia/Jakarta\",\"inputs\":{{}}}}: {error}"
            ))
        })
    }

    fn check(&self) -> Result<(), DirectError> {
        let bad_name = self.name.is_empty()
            || self.name.len() > MAX_NAME_LEN
            || !self.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if bad_name {
            return Err(DirectError::invalid(format!(
                "schedule name {:?}: use 1 to {MAX_NAME_LEN} letters, digits, - or _",
                self.name
            )));
        }
        check_expression(&self.name, &self.expression, self.timezone.as_deref())?;
        if input_of("agent", "", &self.name, &self.inputs).len() > MAX_INPUT_BYTES {
            return Err(DirectError::invalid(format!(
                "schedule {}: its inputs are too long for Scheduler (about {MAX_INPUT_BYTES} bytes at most)",
                self.name
            )));
        }
        Ok(())
    }
}

/// Whether `expression` is a `cron(...)` of six fields or a `rate(...)`, and `timezone` a plausible zone name.
///
/// Scheduler itself says the last word on a field; this catches what is plainly wrong before any AWS call.
fn check_expression(name: &str, expression: &str, timezone: Option<&str>) -> Result<(), DirectError> {
    let invalid = |reason: &str| DirectError::invalid(format!("schedule {name}: {reason}"));
    let expression = expression.trim();
    if let Some(body) = expression.strip_prefix("cron(").and_then(|rest| rest.strip_suffix(')')) {
        let fields = body.split_whitespace().count();
        if fields != 6 {
            return Err(invalid(&format!(
                "a cron expression has six fields (minute hour day-of-month month day-of-week year), not {fields}: \
                 cron(0 9 ? * MON-FRI *)"
            )));
        }
    } else if let Some(body) = expression.strip_prefix("rate(").and_then(|rest| rest.strip_suffix(')')) {
        let mut parts = body.split_whitespace();
        let amount = parts.next().and_then(|amount| amount.parse::<u32>().ok());
        let unit = parts.next();
        let known = matches!(unit, Some("minute" | "minutes" | "hour" | "hours" | "day" | "days"));
        if amount.is_none() || !known || parts.next().is_some() {
            return Err(invalid("a rate looks like rate(1 hour) or rate(15 minutes)"));
        }
        if timezone.is_some() {
            return Err(invalid("a rate has no time zone: leave it out or use cron(...)"));
        }
    } else {
        return Err(invalid("the expression is cron(...) or rate(...)"));
    }
    if let Some(zone) = timezone
        && (zone.is_empty() || !zone.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+')))
    {
        return Err(invalid("the time zone is an IANA name such as Asia/Jakarta"));
    }
    Ok(())
}

/// Checks a deploy's whole set of schedules.
///
/// @throws DirectError(InvalidInput) - too many, a duplicate name, or a schedule that is plainly wrong
pub fn validate(specs: &[ScheduleSpec]) -> Result<(), DirectError> {
    if specs.len() > MAX_SCHEDULES {
        return Err(DirectError::invalid(format!("at most {MAX_SCHEDULES} schedules per deployment")));
    }
    let mut seen = BTreeSet::new();
    for spec in specs {
        spec.check()?;
        if !seen.insert(spec.name.as_str()) {
            return Err(DirectError::invalid(format!("two schedules are named {}", spec.name)));
        }
    }
    Ok(())
}

/// The Function URL event a schedule sends: `POST /v1/workflows/<workflow>/runs` with the key and the inputs.
///
/// The run carries `metadata` `trigger=schedule` and `schedule=<name>`, so Runs can tell it from a call of an app.
fn input_of(workflow: &str, api_key: &str, name: &str, inputs: &serde_json::Map<String, Value>) -> String {
    let path = format!("/v1/workflows/{workflow}/runs");
    let body = json!({ "inputs": inputs, "metadata": { "trigger": "schedule", "schedule": name } }).to_string();
    json!({
        "version": "2.0",
        "routeKey": "$default",
        "rawPath": path,
        "rawQueryString": "",
        "headers": {
            "authorization": format!("Bearer {api_key}"),
            "content-type": "application/json",
            "host": "schedule.graphrt.invalid",
            "user-agent": "graphrt-schedule",
        },
        "requestContext": {
            "domainName": "schedule.graphrt.invalid",
            "http": { "method": "POST", "path": path, "protocol": "HTTP/1.1", "sourceIp": "127.0.0.1", "userAgent": "graphrt-schedule" },
            "stage": "$default",
        },
        "body": body,
        "isBase64Encoded": false,
    })
    .to_string()
}

/// What `apply` does to a group: the names to put (create or update) and the ones to delete.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    pub put: Vec<String>,
    pub delete: Vec<String>,
}

/// Every wanted schedule is put again (the API key may have changed), and every existing one that is not wanted goes.
pub(crate) fn plan(existing: &[String], wanted: &[ScheduleSpec]) -> Plan {
    let wanted_names: BTreeSet<&str> = wanted.iter().map(|spec| spec.name.as_str()).collect();
    Plan {
        put: wanted.iter().map(|spec| spec.name.clone()).collect(),
        delete: existing.iter().filter(|name| !wanted_names.contains(name.as_str())).cloned().collect(),
    }
}

/// The schedules of one function, in its own Scheduler group.
pub(crate) struct Schedules<'a> {
    pub client: &'a AwsRestClient,
    /// The function name, also the group's name.
    pub group: &'a str,
}

/// Where a schedule calls: the function's alias, the role Scheduler uses, and what the event carries.
pub(crate) struct Target<'a> {
    pub function_alias_arn: &'a str,
    pub role_arn: &'a str,
    pub workflow: &'a str,
    pub api_key: &'a str,
}

impl Schedules<'_> {
    fn group_path(&self) -> String {
        format!("/schedule-groups/{}", uri_encode(self.group, false))
    }

    fn schedule_path(name: &str) -> String {
        format!("/schedules/{}", uri_encode(name, false))
    }

    /// Makes the group of the function unless it exists.
    pub async fn ensure_group(&self) -> Result<(), DirectError> {
        let body = json!({ "ClientToken": client_token(self.group) });
        match self.client.json_rest("POST", &self.group_path(), &[], Some(&body)).await {
            Ok(_) => Ok(()),
            Err(error) if error.message.starts_with("ConflictException") => Ok(()),
            Err(error) => Err(DirectError::from_aws(error, "create the schedule group of the function")),
        }
    }

    /// The names of the schedules the group has (empty when there is no group).
    pub async fn names(&self) -> Result<Vec<String>, DirectError> {
        let mut names = Vec::new();
        let mut token: Option<String> = None;
        loop {
            // `ScheduleGroup`, not `GroupName`: a request with the wrong name lists the schedules of the
            // default group, which are other people's.
            let mut query = vec![("ScheduleGroup", self.group), ("MaxResults", "100")];
            if let Some(next) = token.as_deref() {
                query.push(("NextToken", next));
            }
            let page = match self.client.json_rest("GET", "/schedules", &query, None).await {
                Ok(page) => page,
                Err(error) if error.kind == ProviderErrorKind::NotFound => return Ok(Vec::new()),
                Err(error) => return Err(DirectError::from_aws(error, "list the schedules of the function")),
            };
            let listed = page.get("Schedules").and_then(Value::as_array).cloned().unwrap_or_default();
            names.extend(listed.iter().filter_map(|schedule| schedule.get("Name")?.as_str().map(str::to_owned)));
            token = page.get("NextToken").and_then(Value::as_str).map(str::to_owned);
            if token.is_none() {
                return Ok(names);
            }
        }
    }

    /// Creates the schedule, or replaces it when it exists.
    pub async fn put(&self, spec: &ScheduleSpec, target: &Target<'_>) -> Result<(), DirectError> {
        let body = body_of(self.group, spec, target);
        let path = Self::schedule_path(&spec.name);
        let context = format!("put the schedule {}", spec.name);
        match self.client.json_rest("POST", &path, &[], Some(&body)).await {
            Ok(_) => Ok(()),
            Err(error) if error.message.starts_with("ConflictException") => self
                .client
                .json_rest("PUT", &path, &[], Some(&body))
                .await
                .map(|_| ())
                .map_err(|error| DirectError::from_aws(error, &context)),
            Err(error) => Err(DirectError::from_aws(error, &context)),
        }
    }

    /// Deletes one schedule of the function's group; a missing one is fine.
    pub async fn delete(&self, name: &str) -> Result<(), DirectError> {
        // Scheduler wants a token on every delete; a new one each time, the delete is idempotent anyway.
        let token = client_token(name);
        let query = [("groupName", self.group), ("clientToken", token.as_str())];
        match self.client.json_rest("DELETE", &Self::schedule_path(name), &query, None).await {
            Ok(_) => Ok(()),
            Err(error) if error.kind == ProviderErrorKind::NotFound => Ok(()),
            Err(error) => Err(DirectError::from_aws(error, &format!("delete the schedule {name}"))),
        }
    }

    /// Makes the group hold exactly `wanted`. Returns the names put and the names deleted.
    pub async fn apply(
        &self,
        wanted: &[ScheduleSpec],
        target: &Target<'_>,
    ) -> Result<(Vec<String>, Vec<String>), DirectError> {
        let existing = self.names().await?;
        let plan = plan(&existing, wanted);
        if !wanted.is_empty() {
            self.ensure_group().await?;
        }
        for spec in wanted {
            self.put(spec, target).await?;
        }
        for name in &plan.delete {
            self.delete(name).await?;
        }
        Ok((plan.put, plan.delete))
    }

    /// Deletes every schedule of the function and its group; `false` when there was no group.
    /// Only a group of the function is touched, never the default one.
    pub async fn remove_all(&self) -> Result<bool, DirectError> {
        let names = self.names().await?;
        for name in &names {
            self.delete(name).await?;
        }
        let token = client_token(self.group);
        match self.client.json_rest("DELETE", &self.group_path(), &[("clientToken", token.as_str())], None).await {
            Ok(_) => Ok(true),
            Err(error) if error.kind == ProviderErrorKind::NotFound => Ok(false),
            Err(error) => Err(DirectError::from_aws(error, "delete the schedule group of the function")),
        }
    }
}

/// A client token for one request: 1 to 64 characters, different every time.
fn client_token(name: &str) -> String {
    let nanos =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_nanos());
    let mut token = format!("graphrt-{nanos}-{name}");
    token.truncate(64);
    token
}

/// The request body of one schedule, the same for create and update.
fn body_of(group: &str, spec: &ScheduleSpec, target: &Target<'_>) -> Value {
    let mut body = json!({
        "ClientToken": client_token(&spec.name),
        "GroupName": group,
        "ScheduleExpression": spec.expression.trim(),
        "FlexibleTimeWindow": { "Mode": "OFF" },
        "State": "ENABLED",
        "Description": format!("graphrt schedule {} of {group}", spec.name),
        "Target": {
            "Arn": target.function_alias_arn,
            "RoleArn": target.role_arn,
            "Input": input_of(target.workflow, target.api_key, &spec.name, &spec.inputs),
            "RetryPolicy": { "MaximumRetryAttempts": 0, "MaximumEventAgeInSeconds": MAX_EVENT_AGE_SECS },
        },
    });
    if let (Some(zone), Some(object)) = (spec.timezone.as_deref(), body.as_object_mut()) {
        object.insert("ScheduleExpressionTimezone".to_owned(), json!(zone));
    }
    body
}

/// How the asynchronous calls of the function behave: no retry, no old events.
pub(crate) fn async_settings() -> Value {
    json!({ "MaximumRetryAttempts": 0, "MaximumEventAgeInSeconds": MAX_EVENT_AGE_SECS })
}

/// `schedule` of a failed Scheduler call, for a message that tells what to ask the account's admin for.
pub(crate) fn permission_hint(error: DirectError) -> DirectError {
    if error.code == ErrorCode::PermissionDenied {
        return DirectError::new(
            ErrorCode::PermissionDenied,
            format!(
                "{} (schedules need scheduler:CreateScheduleGroup, CreateSchedule, UpdateSchedule, DeleteSchedule, \
                 ListSchedules and DeleteScheduleGroup on the function's group, and iam:PassRole for the role \
                 Scheduler uses)",
                error.message
            ),
        );
    }
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str, expression: &str) -> ScheduleSpec {
        ScheduleSpec {
            name: name.to_owned(),
            expression: expression.to_owned(),
            timezone: Some("Asia/Jakarta".to_owned()),
            inputs: serde_json::Map::new(),
        }
    }

    #[test]
    fn a_schedule_is_read_from_json_and_unknown_fields_are_refused() {
        let parsed = ScheduleSpec::parse(
            r#"{"name":"morning","expression":"cron(0 9 ? * MON-FRI *)","inputs":{"city":"Jakarta"}}"#,
        )
        .unwrap();
        assert_eq!(parsed.name, "morning");
        assert_eq!(parsed.timezone, None);
        assert_eq!(parsed.inputs.get("city"), Some(&json!("Jakarta")));
        assert!(ScheduleSpec::parse(r#"{"name":"a","expression":"rate(1 hour)","extra":1}"#).is_err());
        assert!(ScheduleSpec::parse("not json").is_err());
        assert!(ScheduleSpec::parse(r#"{"name":"a"}"#).is_err());
    }

    #[test]
    fn expressions_are_checked_before_any_aws_call() {
        assert!(validate(&[spec("a", "cron(0 9 ? * MON-FRI *)")]).is_ok());
        assert!(validate(&[ScheduleSpec { timezone: None, ..spec("a", "rate(15 minutes)") }]).is_ok());
        assert!(validate(&[spec("a", "cron(0 9 * * MON-FRI)")]).is_err(), "five fields");
        assert!(validate(&[spec("a", "0 9 * * *")]).is_err(), "not cron(...)");
        assert!(validate(&[spec("a", "rate(soon)")]).is_err());
        assert!(validate(&[spec("a", "rate(1 hour)")]).is_err(), "a rate has no time zone");
        assert!(validate(&[spec("a", "at(2026-12-31T09:00:00)")]).is_err(), "one time schedules are not offered");
        assert!(
            validate(&[ScheduleSpec { timezone: Some("Asia Jakarta".to_owned()), ..spec("a", "cron(0 9 ? * * *)") }])
                .is_err()
        );
    }

    #[test]
    fn names_are_plain_and_unique_and_few() {
        assert!(validate(&[spec("daily-report_2", "cron(0 9 ? * * *)")]).is_ok());
        assert!(validate(&[spec("", "cron(0 9 ? * * *)")]).is_err());
        assert!(validate(&[spec("has space", "cron(0 9 ? * * *)")]).is_err());
        assert!(validate(&[spec(&"a".repeat(65), "cron(0 9 ? * * *)")]).is_err());
        assert!(validate(&[spec("a", "cron(0 9 ? * * *)"), spec("a", "cron(0 10 ? * * *)")]).is_err());
        let many: Vec<ScheduleSpec> =
            (0..=MAX_SCHEDULES).map(|n| spec(&format!("s{n}"), "cron(0 9 ? * * *)")).collect();
        assert!(validate(&many).is_err());
    }

    #[test]
    fn inputs_that_do_not_fit_are_refused() {
        let mut big = spec("a", "cron(0 9 ? * * *)");
        big.inputs.insert("text".to_owned(), json!("x".repeat(MAX_INPUT_BYTES)));
        assert!(validate(&[big]).is_err());
    }

    #[test]
    fn the_event_is_a_function_url_post_with_the_key_and_the_inputs() {
        let mut inputs = serde_json::Map::new();
        inputs.insert("city".to_owned(), json!("Jakarta"));
        let event: Value = serde_json::from_str(&input_of("agent", "KEY", "morning", &inputs)).unwrap();
        assert_eq!(event["version"], "2.0");
        assert_eq!(event["rawPath"], "/v1/workflows/agent/runs");
        assert_eq!(event["requestContext"]["http"]["method"], "POST");
        assert_eq!(event["headers"]["authorization"], "Bearer KEY");
        let body: Value = serde_json::from_str(event["body"].as_str().unwrap()).unwrap();
        assert_eq!(body["inputs"]["city"], "Jakarta");
        assert_eq!(body["metadata"], json!({ "trigger": "schedule", "schedule": "morning" }));
    }

    #[test]
    fn a_deploy_puts_every_wanted_schedule_and_deletes_the_rest() {
        let existing = vec!["old".to_owned(), "keep".to_owned()];
        let wanted = vec![spec("keep", "cron(0 9 ? * * *)"), spec("new", "cron(0 10 ? * * *)")];
        assert_eq!(
            plan(&existing, &wanted),
            Plan { put: vec!["keep".into(), "new".into()], delete: vec!["old".into()] }
        );
        assert_eq!(plan(&existing, &[]), Plan { put: vec![], delete: existing });
    }

    #[test]
    fn a_schedule_never_retries() {
        let target = Target {
            function_alias_arn: "arn:aws:lambda:ap-southeast-1:1:function:graphrt-team-agent:live",
            role_arn: "arn:aws:iam::1:role/s",
            workflow: "agent",
            api_key: "KEY",
        };
        let body = body_of("graphrt-team-agent", &spec("morning", "cron(0 9 ? * MON-FRI *)"), &target);
        assert_eq!(body["Target"]["RetryPolicy"]["MaximumRetryAttempts"], 0);
        assert_eq!(body["GroupName"], "graphrt-team-agent");
        assert_eq!(body["ScheduleExpressionTimezone"], "Asia/Jakarta");
        assert_eq!(body["FlexibleTimeWindow"]["Mode"], "OFF");
        assert_eq!(async_settings()["MaximumRetryAttempts"], 0);
    }

    mod against_a_fake_scheduler {
        use std::collections::BTreeMap;
        use std::sync::{Arc, Mutex};

        use axum::Router;
        use axum::body::Bytes;
        use axum::extract::{Path, State};
        use axum::http::{HeaderMap, Method, StatusCode, Uri};
        use axum::response::{IntoResponse, Response};
        use axum::routing::any;
        use graphrt_util::sigv4::AwsCredentials;

        use super::*;
        use crate::auth::{ChainConfig, CredentialChain};
        use crate::rest::{ApiLimits, ServiceEndpoint};

        #[derive(Default)]
        struct Fake {
            groups: Vec<String>,
            schedules: BTreeMap<String, Value>,
            calls: Vec<String>,
        }

        fn error(status: StatusCode, code: &str) -> Response {
            (status, [("x-amzn-errortype", code.to_owned())], json!({"Message": code}).to_string()).into_response()
        }

        async fn handle(
            State(fake): State<Arc<Mutex<Fake>>>,
            method: Method,
            uri: Uri,
            _headers: HeaderMap,
            body: Bytes,
        ) -> Response {
            let mut fake = fake.lock().unwrap();
            let path = uri.path().to_owned();
            fake.calls.push(format!("{method} {path}"));
            let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            if let Some(group) = path.strip_prefix("/schedule-groups/") {
                return match method.as_str() {
                    "POST" if fake.groups.iter().any(|g| g == group) => {
                        error(StatusCode::CONFLICT, "ConflictException")
                    }
                    "POST" => {
                        fake.groups.push(group.to_owned());
                        json!({}).to_string().into_response()
                    }
                    _ => {
                        if fake.groups.iter().any(|g| g == group) {
                            fake.groups.retain(|g| g != group);
                            json!({}).to_string().into_response()
                        } else {
                            error(StatusCode::NOT_FOUND, "ResourceNotFoundException")
                        }
                    }
                };
            }
            if path == "/schedules" {
                let query = uri.query().unwrap_or_default();
                let group = query.split('&').find_map(|pair| pair.strip_prefix("ScheduleGroup="));
                // Like AWS: without `ScheduleGroup` the default group is listed, with other people's schedules.
                let Some(group) = group else {
                    return json!({ "Schedules": [{ "Name": "studio-office-hours" }] }).to_string().into_response();
                };
                if !fake.groups.iter().any(|known| known == group) {
                    return error(StatusCode::NOT_FOUND, "ResourceNotFoundException");
                }
                let listed: Vec<Value> = fake.schedules.keys().map(|name| json!({ "Name": name })).collect();
                return json!({ "Schedules": listed }).to_string().into_response();
            }
            let name = path.strip_prefix("/schedules/").unwrap_or_default().to_owned();
            match method.as_str() {
                "POST" if fake.schedules.contains_key(&name) => error(StatusCode::CONFLICT, "ConflictException"),
                "POST" | "PUT" => {
                    fake.schedules.insert(name, body);
                    json!({ "ScheduleArn": "arn" }).to_string().into_response()
                }
                _ if !uri.query().unwrap_or_default().contains("clientToken=graphrt-") => {
                    error(StatusCode::BAD_REQUEST, "ValidationException")
                }
                _ => match fake.schedules.remove(&name) {
                    Some(_) => json!({}).to_string().into_response(),
                    None => error(StatusCode::NOT_FOUND, "ResourceNotFoundException"),
                },
            }
        }

        async fn start() -> (Arc<Mutex<Fake>>, AwsRestClient) {
            let fake = Arc::new(Mutex::new(Fake::default()));
            let app = Router::new()
                .route("/schedules", any(handle))
                .route(
                    "/schedules/{name}",
                    any(|state, path: Path<String>, method, uri, headers, body| {
                        let _ = path;
                        handle(state, method, uri, headers, body)
                    }),
                )
                .route("/schedule-groups/{name}", any(handle))
                .with_state(Arc::clone(&fake));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base_url = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let chain = CredentialChain::new(
                ChainConfig {
                    static_credentials: Some(AwsCredentials {
                        access_key_id: "AKIDEXAMPLE".into(),
                        secret_access_key: "secret".into(),
                        session_token: None,
                    }),
                    region: "ap-southeast-1".into(),
                    imds_disabled: true,
                    ..Default::default()
                },
                Default::default(),
            )
            .unwrap();
            let endpoint = ServiceEndpoint { base_url, region: "ap-southeast-1".into(), service: "scheduler".into() };
            (fake, AwsRestClient::new(Arc::new(chain), endpoint, ApiLimits::default()).unwrap())
        }

        fn target() -> Target<'static> {
            Target {
                function_alias_arn: "arn:aws:lambda:ap-southeast-1:1:function:graphrt-team-agent:live",
                role_arn: "arn:aws:iam::1:role/s",
                workflow: "agent",
                api_key: "KEY",
            }
        }

        #[tokio::test]
        async fn a_deploy_makes_the_group_hold_exactly_the_wanted_schedules() {
            let (fake, client) = start().await;
            let schedules = Schedules { client: &client, group: "graphrt-team-agent" };
            let first = [spec("morning", "cron(0 9 ? * MON-FRI *)"), spec("evening", "cron(0 18 ? * * *)")];
            let (put, deleted) = schedules.apply(&first, &target()).await.unwrap();
            assert_eq!((put.len(), deleted.len()), (2, 0));
            assert_eq!(fake.lock().unwrap().groups, ["graphrt-team-agent"]);

            // A later deploy changes one, drops one, and puts the kept one again (the key may have changed).
            let second = [spec("morning", "cron(30 9 ? * MON-FRI *)")];
            let (put, deleted) = schedules.apply(&second, &target()).await.unwrap();
            assert_eq!((put, deleted), (vec!["morning".to_owned()], vec!["evening".to_owned()]));
            let state = fake.lock().unwrap();
            assert_eq!(state.schedules.keys().collect::<Vec<_>>(), ["morning"]);
            assert_eq!(state.schedules["morning"]["ScheduleExpression"], "cron(30 9 ? * MON-FRI *)");
            assert_eq!(state.schedules["morning"]["Target"]["RetryPolicy"]["MaximumRetryAttempts"], 0);
        }

        #[tokio::test]
        async fn removing_deletes_every_schedule_and_the_group() {
            let (fake, client) = start().await;
            let schedules = Schedules { client: &client, group: "graphrt-team-agent" };
            schedules.apply(&[spec("a", "cron(0 9 ? * * *)")], &target()).await.unwrap();
            assert!(schedules.remove_all().await.unwrap());
            assert!(fake.lock().unwrap().schedules.is_empty() && fake.lock().unwrap().groups.is_empty());
            assert!(!schedules.remove_all().await.unwrap(), "a second removal finds nothing");
        }

        #[tokio::test]
        async fn a_function_without_a_group_removes_nothing_of_the_default_group() {
            let (fake, client) = start().await;
            let schedules = Schedules { client: &client, group: "graphrt-team-agent" };
            assert!(schedules.names().await.unwrap().is_empty(), "no group, no schedule of its own");
            assert!(!schedules.remove_all().await.unwrap());
            let calls = fake.lock().unwrap().calls.clone();
            assert!(calls.iter().all(|call| !call.contains("studio-office-hours")), "{calls:?}");
            assert!(calls.iter().all(|call| !call.starts_with("DELETE /schedules/")), "{calls:?}");
        }

        #[tokio::test]
        async fn no_schedules_wanted_creates_no_group() {
            let (fake, client) = start().await;
            let schedules = Schedules { client: &client, group: "graphrt-team-agent" };
            schedules.apply(&[], &target()).await.unwrap();
            assert!(fake.lock().unwrap().groups.is_empty());
        }
    }
}
