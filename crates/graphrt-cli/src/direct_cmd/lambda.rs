//! `graphrt deploy --target lambda --direct` (feature `deploy-aws`): the AWS
//! Lambda side of [`super`], see `docs/deploy-direct-aws.md`. Same flags, JSON
//! Lines and exit codes as Fly and Cloud Run, plus `--profile`.
//!
//! Credentials come from the standard AWS places, in this order: the profile
//! named by `--profile` or `AWS_PROFILE` (`~/.aws/credentials`, `~/.aws/config`);
//! else `AWS_ACCESS_KEY_ID` / `AWS_SECRET_ACCESS_KEY` / `AWS_SESSION_TOKEN`; else
//! the `default` profile; else a container or instance role. The region comes from
//! `--region`, else `AWS_REGION` / `AWS_DEFAULT_REGION`, else the profile.

use std::sync::Arc;

use graphrt_provider_api::direct::{ServiceMode, StepEvent, workflow_name_of};
use graphrt_provider_aws::auth::profile::{SharedFiles, load_profile};
use graphrt_provider_aws::auth::{ChainConfig, Clock, CredentialChain};
use graphrt_provider_aws::direct::{
    DEFAULT_ADAPTER_IMAGE, DeployRequest, DirectError, DirectSettings, ErrorCode, LambdaDirect, ScheduleSpec,
    function_name_for, is_region_code,
};
use serde_json::{Value, json};

#[cfg(feature = "channel-telegram")]
use super::lambda_telegram;
use super::{Failure, Reporter, common_deploy, runtime};
use crate::deploy_cmd::{DeployAction, DeployRunArgs, DirectTargetArgs};

/// Overrides every AWS endpoint (tests against a fake AWS).
const ENDPOINT_ENV: &str = "GRAPHRT_AWS_ENDPOINT_URL";
/// Overrides the Lambda Web Adapter image.
const ADAPTER_IMAGE_ENV: &str = "GRAPHRT_LAMBDA_ADAPTER_IMAGE";

/// Image repository of the published graphrt image (agent flavour).
const IMAGE_REPOSITORY: &str = "ghcr.io/graphrt/graphrt";

impl From<DirectError> for Failure {
    fn from(error: DirectError) -> Self {
        Self::new(error.code.as_str(), error.message)
    }
}

/// Flags of the Fly deployer that mean nothing on Lambda.
fn refuse_fly_only_flags(args: &DeployRunArgs) -> Result<(), Failure> {
    if args.org.is_some() {
        return Err(Failure::invalid("--org is a Fly setting: on AWS the account comes from the credentials"));
    }
    if args.project.is_some() || !args.labels.is_empty() {
        return Err(Failure::invalid("--project and --label are Cloud Run options (--target cloud-run)"));
    }
    Ok(())
}

/// Channels that need a process running between messages, which Lambda does
/// not keep: Telegram by long polling and Slack's Socket Mode. Telegram by
/// webhook (`TELEGRAM_WEBHOOK_SECRET`) works: Telegram posts to the function URL.
fn refuse_always_on_channels(
    channels: &[graphrt_provider_api::direct::DirectChannel],
    has_secret: impl Fn(&str) -> bool,
) -> Result<(), Failure> {
    use graphrt_provider_api::direct::DirectChannel;
    if channels.contains(&DirectChannel::Telegram) {
        if !has_secret("TELEGRAM_WEBHOOK_SECRET") {
            return Err(Failure::invalid(
                "--channel telegram without TELEGRAM_WEBHOOK_SECRET asks Telegram for new messages all the time, \
                 which needs a server that keeps running. On Lambda use the webhook: add --secret \
                 TELEGRAM_WEBHOOK_SECRET (any long random text of letters, digits, _ and -) and --secret \
                 TELEGRAM_BOT_TOKEN, or deploy it with --target fly --mode always-on",
            ));
        }
        if !has_secret("TELEGRAM_BOT_TOKEN") {
            return Err(Failure::invalid(
                "--channel telegram needs --secret TELEGRAM_BOT_TOKEN (the token @BotFather gave the bot)",
            ));
        }
    }
    if channels.contains(&DirectChannel::Slack) && has_secret("SLACK_APP_TOKEN") {
        return Err(Failure::invalid(
            "--channel slack with SLACK_APP_TOKEN (Socket Mode) keeps a socket open, which Lambda does not: leave \
             out SLACK_APP_TOKEN and use the Events API with SLACK_SIGNING_SECRET",
        ));
    }
    Ok(())
}

/// What `--set` gives the Lambda deployer: the two roles it may be told to use.
#[derive(Debug, Default, PartialEq, Eq)]
struct RoleSettings {
    /// `role_arn=`: the function's execution role.
    role_arn: Option<String>,
    /// `scheduler_role_arn=`: the role Scheduler uses to call the function.
    scheduler_role_arn: Option<String>,
}

/// `role_arn=ARN` and `scheduler_role_arn=ARN`, the only settings the Lambda deployer takes.
fn role_settings(settings: &[String]) -> Result<RoleSettings, Failure> {
    let mut roles = RoleSettings::default();
    for setting in settings {
        match setting.split_once('=') {
            Some((key @ ("role_arn" | "scheduler_role_arn"), value))
                if value.starts_with("arn:aws") && value.contains(":role/") =>
            {
                let slot = if key == "role_arn" { &mut roles.role_arn } else { &mut roles.scheduler_role_arn };
                *slot = Some(value.to_owned());
            }
            Some((key @ ("role_arn" | "scheduler_role_arn"), _)) => {
                return Err(Failure::invalid(format!(
                    "--set {key}= takes an IAM role ARN (arn:aws:iam::<account>:role/<name>)"
                )));
            }
            _ => {
                return Err(Failure::invalid(format!(
                    "--set {setting}: --target lambda --direct only takes role_arn=ARN and scheduler_role_arn=ARN"
                )));
            }
        }
    }
    Ok(roles)
}

/// The schedules `--schedule` and `--no-schedules` ask for: `None` leaves them as they are.
fn schedules_asked(args: &DeployRunArgs) -> Result<Option<Vec<ScheduleSpec>>, Failure> {
    if args.serve.no_schedules {
        return Ok(Some(Vec::new()));
    }
    if args.serve.schedule.is_empty() {
        return Ok(None);
    }
    let specs = args.serve.schedule.iter().map(|text| ScheduleSpec::parse(text)).collect::<Result<Vec<_>, _>>()?;
    graphrt_provider_aws::direct::schedule::validate(&specs)?;
    Ok(Some(specs))
}

/// `graphrt deploy --target lambda --direct ... <agent>`.
pub(super) fn run_deploy(args: &DeployRunArgs, reporter: &mut Reporter) -> Result<(), Failure> {
    refuse_fly_only_flags(args)?;
    let roles = role_settings(&args.settings)?;
    let schedules = schedules_asked(args)?;
    let common = common_deploy(args, reporter)?;
    if common.mode == ServiceMode::AlwaysOn {
        return Err(Failure::invalid(
            "--mode always-on is not offered on Lambda: an instance starts on each request and nothing runs (or is \
             billed) while idle. Use --target fly --mode always-on for an agent that must keep running",
        ));
    }
    common.serve.validate().map_err(Failure::invalid)?;
    refuse_always_on_channels(&common.serve.channels, |name| {
        common.secrets.contains_key(name) || common.secret_refs.iter().any(|reference| reference.name == name)
    })?;
    if common.serve.memory {
        return Err(Failure::invalid(
            "the agent keeps long term memory (`long_term_memory`), which Lambda has no disk to keep between \
             requests: its notes would be lost and two requests at once would write them apart. Use --target fly \
             or --target cloud-run, whose store keeps them",
        ));
    }
    let workflow = workflow_name_of(&common.agent.file_name);
    #[cfg(feature = "channel-telegram")]
    let (telegram_channels, telegram_secrets) = (common.serve.channels.clone(), common.secrets.clone());
    let direct = direct_for(&common.deployment, args.app.as_deref(), args.region.as_deref(), args.profile.as_deref())?;
    let image = args.image.clone().or_else(|| super::default_image_for(&common.serve)).unwrap_or_else(default_image);
    let request = DeployRequest {
        deployment: common.deployment,
        version: common.version,
        image,
        adapter_image: std::env::var(ADAPTER_IMAGE_ENV)
            .ok()
            .filter(|image| !image.is_empty())
            .unwrap_or_else(|| DEFAULT_ADAPTER_IMAGE.to_owned()),
        secrets: common.secrets,
        secret_refs: common.secret_refs,
        api_key_candidate: common.api_key_candidate,
        signing_key_candidate: common.signing_key_candidate,
        rotate_api_key: args.rotate_api_key,
        agent: common.agent,
        serve_flags: common.serve.serve_flags(&workflow, "", false),
        serve_summary: serde_json::to_value(common.serve.summary()).unwrap_or(Value::Null),
        workflow,
        role_arn: roles.role_arn,
        schedules,
        scheduler_role_arn: roles.scheduler_role_arn,
        store: common.serve.needs_store(),
        drop_store: args.serve.drop_store,
        now_ms: graphrt_core::store::now_ms(),
    };
    let outcome = runtime()?
        .block_on(direct.deploy(&request, &mut |event| reporter.step(&event)))
        .map_err(|failure| Failure { api_key: failure.api_key, ..Failure::from(failure.error) })?;
    let mut fields = json!({
        "action": "deploy", "url": outcome.url, "version": outcome.version, "app": outcome.app,
        "region": outcome.region, "workflow": outcome.workflow, "serve": outcome.serve, "store": outcome.store,
        "image": request.image, "schedules": outcome.schedules,
    });
    #[cfg(feature = "channel-telegram")]
    let telegram_note = register_telegram(&telegram_channels, &telegram_secrets, &outcome.url, &mut fields);
    let mut human = format!(
        "deployed {} to {} (POST {}/v1/workflows/{}/runs)",
        outcome.version, outcome.url, outcome.url, outcome.workflow
    );
    if outcome.serve.get("chat").is_some_and(|chat| !chat.is_null()) {
        human.push_str(&format!("\nchat page: {}/chat/", outcome.url));
    }
    if let Some(store) = &outcome.store {
        let note = if store.in_use { "in use" } else { "kept, not used by this version: --drop-store deletes it" };
        human.push_str(&format!("\nstore: S3 bucket {} in {} ({note})", store.bucket, store.region));
    }
    if outcome.serve.get("monitor").and_then(Value::as_bool) == Some(true) {
        human.push_str(&format!("\nmonitoring page: {}/monitor/", outcome.url));
    }
    if let Some(schedules) = &outcome.schedules {
        if schedules.is_empty() {
            human.push_str("\nschedules: none");
        } else {
            human.push_str(&format!("\nschedules: {}", schedules.join(", ")));
        }
    }
    if outcome.resumed {
        human.push_str("\nthe deployment was paused: this deploy put it back online");
    }
    #[cfg(feature = "channel-telegram")]
    if let Some(note) = telegram_note {
        human.push_str(&format!("\n{note}"));
    }
    reporter.result(fields, outcome.api_key.as_deref(), &human);
    Ok(())
}

/// `graphrt deploy status|list-versions|rollback|pause|resume|remove --target lambda --direct`.
pub(super) fn run_action(action: &DeployAction, reporter: &mut Reporter) -> Result<(), Failure> {
    let target: &DirectTargetArgs = action.target();
    if target.org.is_some() {
        return Err(Failure::invalid("--org is a Fly setting: on AWS the account comes from the credentials"));
    }
    if target.project.is_some() {
        return Err(Failure::invalid("--project is a Cloud Run option (--target cloud-run)"));
    }
    if let DeployAction::AddApiKey { name, .. } | DeployAction::RevokeApiKey { name, .. } = action
        && !graphrt_util::api_keys::valid_name(name)
    {
        return Err(Failure::invalid(format!(
            "API key name {name:?} must be 1-{} characters: lowercase letters, digits, `_` or `-`, starting with a \
             letter or digit",
            graphrt_util::api_keys::MAX_NAME_LEN
        )));
    }
    let direct =
        direct_for(&target.deployment, target.app.as_deref(), target.region.as_deref(), target.profile.as_deref())?;
    let runtime = runtime()?;
    // A key made by `add-api-key` is the one value this command prints: hidden from every other line.
    let mut shown_key = None;
    if let DeployAction::AddApiKey { .. } = action {
        let key = super::generate_api_key()?;
        reporter.hide(&key);
        shown_key = Some(key);
    }
    let signing_key = match action {
        DeployAction::AddApiKey { .. } | DeployAction::RevokeApiKey { .. } => {
            let signing = super::generate_api_key()?;
            reporter.hide(&signing);
            signing
        }
        _ => String::new(),
    };
    let reporter: &Reporter = reporter;
    let mut progress = |event: StepEvent| reporter.step(&event);
    let app = direct.function_name().to_owned();
    let (fields, human) = match action {
        DeployAction::Status(_) => {
            let status = runtime.block_on(direct.status())?;
            let human = format!(
                "{}: {} ({}), version {}, deployed {}",
                status.app,
                serde_json::to_value(status.status).unwrap_or(Value::Null).as_str().unwrap_or("unknown"),
                if status.url.is_empty() { "no URL yet" } else { status.url.as_str() },
                status.current_version.as_deref().unwrap_or("-"),
                status.last_deployed_at.as_deref().unwrap_or("-")
            );
            (serde_json::to_value(&status).unwrap_or(Value::Null), human)
        }
        DeployAction::ListVersions(_) => {
            let versions = runtime.block_on(direct.list_versions())?;
            let human = versions
                .iter()
                .map(|entry| {
                    let marker = if entry.current { "*" } else { " " };
                    format!("{marker} {}  {}  {}", entry.label, entry.deployed_at.as_deref().unwrap_or("-"), entry.role)
                })
                .collect::<Vec<_>>()
                .join("\n");
            let current_version = versions.iter().find(|entry| entry.current).map(|entry| entry.label.clone());
            let url = runtime.block_on(direct.status()).map(|status| status.url).unwrap_or_default();
            let fields = json!({
                "app": app, "region": direct.region(), "url": url, "current_version": current_version, "versions": versions,
            });
            (fields, human)
        }
        DeployAction::Rollback { version, .. } => {
            let serving = runtime.block_on(direct.rollback(version, &mut progress))?;
            let human = format!("{} now serves {}", serving.url, serving.version);
            (serde_json::to_value(&serving).unwrap_or(Value::Null), human)
        }
        DeployAction::Pause(_) => {
            let changed = runtime.block_on(direct.pause())?;
            let url = runtime.block_on(direct.status())?.url;
            let human = format!("{app} paused{}", if changed { "" } else { " (already)" });
            (json!({"app": app, "region": direct.region(), "url": url, "status": "paused", "changed": changed}), human)
        }
        DeployAction::Resume(_) => {
            let serving = runtime.block_on(direct.resume(&mut progress))?;
            let version = serving.as_ref().map(|serving| serving.version.clone());
            let url = match &serving {
                Some(serving) => serving.url.clone(),
                None => runtime.block_on(direct.status())?.url,
            };
            let human = format!("{app} online{}", if serving.is_some() { "" } else { " (was not paused)" });
            let fields = json!({
                "app": app, "region": direct.region(), "url": url, "status": "online",
                "version": version, "changed": serving.is_some(),
            });
            (fields, human)
        }
        DeployAction::ListApiKeys(_) => {
            let keys = runtime.block_on(direct.list_api_keys())?;
            let url = runtime.block_on(direct.status())?.url;
            let human = keys
                .iter()
                .map(|key| format!("{}{}", key.name, if key.legacy { " (plain key of an older deploy)" } else { "" }))
                .collect::<Vec<_>>()
                .join("\n");
            (json!({"app": app, "region": direct.region(), "url": url, "api_keys": keys}), human)
        }
        DeployAction::AddApiKey { name, .. } => {
            let key = shown_key.as_deref().unwrap_or_default();
            let serving = runtime.block_on(direct.add_api_key(name, key, &signing_key, &mut progress))?;
            let human = format!("added API key {name} to {}: the other keys keep working", serving.url);
            let fields = json!({
                "action": "add-api-key", "app": app, "region": direct.region(), "url": serving.url,
                "version": serving.version, "name": name,
            });
            reporter.result(fields, shown_key.as_deref(), &human);
            return Ok(());
        }
        DeployAction::RevokeApiKey { name, .. } => {
            let serving = runtime.block_on(direct.revoke_api_key(name, &signing_key, &mut progress))?;
            let human = format!("revoked API key {name} of {}: the other keys keep working", serving.url);
            let fields = json!({
                "app": app, "region": direct.region(), "url": serving.url, "version": serving.version, "name": name,
            });
            (fields, human)
        }
        DeployAction::Remove(_) => {
            // The bot's token and the function's address, read before the function goes.
            #[cfg(feature = "channel-telegram")]
            let telegram = runtime.block_on(telegram_before_remove(&direct));
            let removed = runtime.block_on(direct.remove())?;
            let mut human =
                format!("{app} {}", if removed { "removed" } else { "did not exist (leftovers cleaned up)" });
            #[cfg(feature = "channel-telegram")]
            if let Some((token, url)) = telegram {
                match runtime.block_on(lambda_telegram::unregister(&token, &url, telegram_api_override().as_deref())) {
                    Ok(true) => human.push_str("\nTelegram: the webhook of the bot was removed"),
                    Ok(false) => human.push_str("\nTelegram: the bot's webhook points elsewhere, left as it is"),
                    Err(error) => human.push_str(&format!("\nTelegram: the webhook was not removed ({error})")),
                }
            }
            (json!({"app": app, "region": direct.region(), "removed": removed}), human)
        }
    };
    let mut fields = fields;
    if let Some(object) = fields.as_object_mut() {
        object.insert("action".to_owned(), Value::from(action.name()));
    }
    reporter.result(fields, None, &human);
    Ok(())
}

/// Overrides `api.telegram.org` (tests against a fake Telegram).
#[cfg(feature = "channel-telegram")]
const TELEGRAM_API_ENV: &str = "GRAPHRT_TELEGRAM_API_URL";

#[cfg(feature = "channel-telegram")]
fn telegram_api_override() -> Option<String> {
    std::env::var(TELEGRAM_API_ENV).ok().filter(|value| !value.is_empty())
}

/// Tells Telegram where the deployed function is, when the deploy has the token and the webhook secret as
/// values. Says what happened in `fields["telegram_webhook"]` and returns the line for people.
#[cfg(feature = "channel-telegram")]
fn register_telegram(
    channels: &[graphrt_provider_api::direct::DirectChannel],
    secrets: &std::collections::BTreeMap<String, String>,
    function_url: &str,
    fields: &mut Value,
) -> Option<String> {
    let hook = lambda_telegram::hook(channels, secrets, function_url)?;
    let result = runtime().and_then(|runtime| {
        runtime
            .block_on(lambda_telegram::register(&hook, telegram_api_override().as_deref()))
            .map_err(|error| Failure::new(ErrorCode::Internal.as_str(), error))
    });
    let (state, note) = match result {
        Ok(()) => (json!({"registered": true, "url": hook.url}), format!("Telegram posts updates to {}", hook.url)),
        Err(failure) => (
            json!({"registered": false, "error": failure.message}),
            format!("warning: Telegram was not told the address of the agent: {}", failure.message),
        ),
    };
    if let Some(object) = fields.as_object_mut() {
        object.insert("telegram_webhook".to_owned(), state);
    }
    Some(note)
}

/// The token of the bot (kept in the function's environment) and the function's address, before the function is
/// removed. `None` when the function is not there, has no Telegram token, or cannot be read.
#[cfg(feature = "channel-telegram")]
async fn telegram_before_remove(direct: &LambdaDirect) -> Option<(String, String)> {
    let token = direct.secret_value(lambda_telegram::TOKEN_SECRET).await.ok().flatten()?;
    let url = direct.status().await.ok()?.url;
    (!url.is_empty()).then_some((token, url))
}

/// The published image of this graphrt version.
fn default_image() -> String {
    format!("{IMAGE_REPOSITORY}:{}", env!("CARGO_PKG_VERSION"))
}

/// The credential chain and the profile's region.
///
/// @throws Failure(missing_credentials) - a named profile without usable keys
fn credentials(profile_flag: Option<&str>) -> Result<(ChainConfig, Option<String>), Failure> {
    let lookup = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let mut config = ChainConfig::from_env();
    let named = profile_flag.map(str::to_owned).or_else(|| lookup("AWS_PROFILE"));
    let env_keys = config.static_credentials.is_some();
    let profile_name = match (&named, env_keys) {
        (Some(name), _) => name.clone(),
        (None, true) => return Ok((config, None)),
        (None, false) => "default".to_owned(),
    };
    let files = SharedFiles::from_lookup(lookup);
    match load_profile(&profile_name, &files) {
        Ok(profile) => {
            let region = profile.region.clone();
            match (profile.credentials, profile.delegated) {
                (Some(keys), _) => config.static_credentials = Some(keys),
                (None, Some(kind)) => {
                    return Err(Failure::new(
                        ErrorCode::MissingCredentials.as_str(),
                        format!(
                            "AWS profile {profile_name} signs in with {kind}, which graphrt does not run itself. \
                             Run `eval \"$(aws configure export-credentials --profile {profile_name} --format env)\"` \
                             and deploy again without --profile, or use a profile with an access key"
                        ),
                    ));
                }
                (None, None) if named.is_some() => {
                    return Err(Failure::new(
                        ErrorCode::MissingCredentials.as_str(),
                        format!(
                            "AWS profile {profile_name} has no access key: run `aws configure --profile {profile_name}`"
                        ),
                    ));
                }
                (None, None) => {}
            }
            Ok((config, region))
        }
        Err(error) if named.is_some() => Err(Failure::new(ErrorCode::MissingCredentials.as_str(), error.0)),
        // No profile file: a container or instance role may still provide credentials.
        Err(_) => Ok((config, None)),
    }
}

/// The deployer of a deployment's function in the chosen region.
fn direct_for(
    deployment: &str,
    function: Option<&str>,
    region_flag: Option<&str>,
    profile: Option<&str>,
) -> Result<LambdaDirect, Failure> {
    let (mut config, profile_region) = credentials(profile)?;
    let lookup = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let region = region_flag
        .map(str::to_owned)
        .or_else(|| lookup("AWS_REGION"))
        .or_else(|| lookup("AWS_DEFAULT_REGION"))
        .or(profile_region)
        .ok_or_else(|| {
            Failure::invalid("choose the AWS region with --region, for example --region ap-southeast-1 (Singapore)")
        })?;
    if !is_region_code(&region) {
        return Err(Failure::new(
            ErrorCode::RegionUnavailable.as_str(),
            format!("{region:?} is not an AWS region code: use one such as ap-southeast-1, us-east-1 or eu-west-1"),
        ));
    }
    config.region.clone_from(&region);
    let function = match function {
        Some(name) => name.to_owned(),
        None => function_name_for(deployment)?,
    };
    let mut settings = DirectSettings::new(&region);
    if let Some(endpoint) = lookup(ENDPOINT_ENV) {
        for service in [
            &mut settings.lambda,
            &mut settings.ecr,
            &mut settings.iam,
            &mut settings.sts,
            &mut settings.logs,
            &mut settings.scheduler,
        ] {
            service.base_url.clone_from(&endpoint);
        }
        settings.s3_base_url = Some(endpoint.clone());
        config.sts_endpoint = Some(endpoint);
        config.imds_disabled = true;
    }
    let chain = CredentialChain::new(config, Clock::default())
        .map_err(|error| Failure::new(ErrorCode::Internal.as_str(), error.to_string()))?;
    Ok(LambdaDirect::new(settings, function, Arc::new(chain))?)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn only_the_two_roles_may_be_set() {
        assert_eq!(role_settings(&[]).unwrap(), RoleSettings::default());
        let roles = role_settings(&[
            "role_arn=arn:aws:iam::123456789012:role/agents".to_owned(),
            "scheduler_role_arn=arn:aws:iam::123456789012:role/schedules".to_owned(),
        ])
        .unwrap();
        assert_eq!(roles.role_arn.as_deref(), Some("arn:aws:iam::123456789012:role/agents"));
        assert_eq!(roles.scheduler_role_arn.as_deref(), Some("arn:aws:iam::123456789012:role/schedules"));
        assert!(role_settings(&["role_arn=agents".to_owned()]).is_err());
        assert!(role_settings(&["scheduler_role_arn=agents".to_owned()]).is_err());
        assert!(role_settings(&["memory=2048".to_owned()]).unwrap_err().message.contains("only takes role_arn"));
    }

    #[test]
    fn telegram_goes_to_lambda_only_by_webhook() {
        use graphrt_provider_api::direct::DirectChannel::{Slack, Telegram, WhatsApp};
        let has = |names: &'static [&'static str]| move |name: &str| names.contains(&name);
        // Long polling cannot run between requests.
        let polling = refuse_always_on_channels(&[Telegram], has(&["TELEGRAM_BOT_TOKEN"])).unwrap_err();
        assert!(polling.message.contains("TELEGRAM_WEBHOOK_SECRET"), "{}", polling.message);
        let no_token = refuse_always_on_channels(&[Telegram], has(&["TELEGRAM_WEBHOOK_SECRET"])).unwrap_err();
        assert!(no_token.message.contains("TELEGRAM_BOT_TOKEN"), "{}", no_token.message);
        refuse_always_on_channels(&[Telegram, WhatsApp], has(&["TELEGRAM_BOT_TOKEN", "TELEGRAM_WEBHOOK_SECRET"]))
            .unwrap();
        // Slack's Socket Mode is still refused.
        assert!(refuse_always_on_channels(&[Slack], has(&["SLACK_APP_TOKEN"])).is_err());
        refuse_always_on_channels(&[Slack], has(&["SLACK_SIGNING_SECRET"])).unwrap();
    }
}
