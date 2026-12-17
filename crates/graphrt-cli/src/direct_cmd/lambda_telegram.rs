//! Telegram on Lambda, by webhook (`docs/channels.md`, "Telegram with a webhook").
//!
//! Lambda runs nothing between requests, so only the webhook mode of `graphrt serve --channel telegram` fits it:
//! Telegram posts each update to the function's public URL with the webhook secret in a header. Telling Telegram
//! where to post (`setWebhook`) cannot wait for the function to start (a function nobody calls never starts), and
//! on a first deploy the function URL is not known when the function is configured. So the deploy does it itself,
//! once the URL exists, and `remove` takes the webhook away again.
//!
//! Only secrets given as values (`--secret NAME`) can be used here: a secret that is a Secrets Manager reference
//! is read by the function when it starts, never by the deploy. Then the function registers the webhook itself
//! when it starts and knows its `--public-url`.

use std::collections::BTreeMap;
use std::time::Duration;

use graphrt_channel::Secret;
use graphrt_channel::telegram::TelegramBot;
use graphrt_provider_api::direct::DirectChannel;

/// The secret holding the bot token (`DirectChannel::Telegram.secret_names()`).
pub(super) const TOKEN_SECRET: &str = "TELEGRAM_BOT_TOKEN";
/// The secret `graphrt serve` reads to choose webhook mode and to check each delivery.
pub(super) const WEBHOOK_SECRET: &str = "TELEGRAM_WEBHOOK_SECRET";
/// The path `graphrt serve` takes Telegram's updates on for the channel named `telegram`.
const WEBHOOK_PATH: &str = "/v1/channels/telegram/webhook";

/// What `setWebhook` needs after a deploy.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Hook {
    pub(super) token: String,
    pub(super) secret: String,
    /// The address Telegram posts to: the function URL and [`WEBHOOK_PATH`].
    pub(super) url: String,
}

/// The webhook to register for a deploy of `channels` with the secrets given as values.
///
/// `None` when Telegram is not a channel of the deploy, or when the token or the webhook secret is a
/// reference (the function then registers the webhook when it starts).
pub(super) fn hook(channels: &[DirectChannel], secrets: &BTreeMap<String, String>, function_url: &str) -> Option<Hook> {
    if !channels.contains(&DirectChannel::Telegram) {
        return None;
    }
    let token = secrets.get(TOKEN_SECRET)?.trim();
    let secret = secrets.get(WEBHOOK_SECRET)?.trim();
    let base = function_url.trim_end_matches('/');
    if token.is_empty() || secret.is_empty() || base.is_empty() {
        return None;
    }
    Some(Hook { token: token.to_owned(), secret: secret.to_owned(), url: format!("{base}{WEBHOOK_PATH}") })
}

fn bot(token: &str, base_url: Option<&str>) -> Result<TelegramBot, String> {
    let http = graphrt_util::client::ClientOptions::new()
        .connect_timeout(Duration::from_secs(10))
        .no_redirects()
        .user_agent(concat!("graphrt/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| error.message().to_owned())?;
    let bot = TelegramBot::new(http, Secret::new(token.to_owned())).map_err(|error| error.to_string())?;
    Ok(match base_url {
        Some(base) => bot.with_base_url(base),
        None => bot,
    })
}

/// Have Telegram post to `hook.url`. The error never holds the token.
pub(super) async fn register(hook: &Hook, base_url: Option<&str>) -> Result<(), String> {
    let bot = bot(&hook.token, base_url)?;
    bot.set_webhook(&hook.url, &Secret::new(hook.secret.clone())).await.map_err(|error| error.to_string())
}

/// Take the webhook away after the function at `function_url` was removed.
///
/// Only a webhook that points at that function goes: the same bot may answer somewhere else now.
/// Returns whether one was removed.
pub(super) async fn unregister(token: &str, function_url: &str, base_url: Option<&str>) -> Result<bool, String> {
    let bot = bot(token, base_url)?;
    let base = function_url.trim_end_matches('/');
    match bot.webhook_url().await.map_err(|error| error.to_string())? {
        Some(url) if !base.is_empty() && url.starts_with(base) => {
            bot.delete_webhook().await.map_err(|error| error.to_string())?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn secrets(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect()
    }

    #[test]
    fn the_hook_is_the_function_url_and_the_webhook_path() {
        let given = secrets(&[(TOKEN_SECRET, "123456:ABC-def"), (WEBHOOK_SECRET, "long_secret-1")]);
        let hook = hook(&[DirectChannel::Telegram], &given, "https://abc.lambda-url.ap-southeast-1.on.aws/").unwrap();
        assert_eq!(hook.url, "https://abc.lambda-url.ap-southeast-1.on.aws/v1/channels/telegram/webhook");
        assert_eq!((hook.token.as_str(), hook.secret.as_str()), ("123456:ABC-def", "long_secret-1"));
    }

    #[test]
    fn no_hook_without_telegram_or_without_both_values() {
        let both = secrets(&[(TOKEN_SECRET, "123456:ABC-def"), (WEBHOOK_SECRET, "long_secret-1")]);
        assert!(hook(&[DirectChannel::WhatsApp], &both, "https://x.example").is_none());
        let token_only = secrets(&[(TOKEN_SECRET, "123456:ABC-def")]);
        assert!(hook(&[DirectChannel::Telegram], &token_only, "https://x.example").is_none());
        let blank = secrets(&[(TOKEN_SECRET, " "), (WEBHOOK_SECRET, "long_secret-1")]);
        assert!(hook(&[DirectChannel::Telegram], &blank, "https://x.example").is_none());
        assert!(hook(&[DirectChannel::Telegram], &both, "").is_none());
    }

    /// A fake Telegram: answers every call with `reply` and keeps the request lines it saw.
    async fn fake_telegram(reply: &'static str) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = std::sync::Arc::clone(&seen);
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { return };
                let mut buffer = vec![0u8; 8192];
                let read = stream.read(&mut buffer).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
                let line = request.lines().next().unwrap_or_default().to_owned();
                let body = request.split("\r\n\r\n").nth(1).unwrap_or_default().to_owned();
                log.lock().unwrap().push(format!("{line} {body}"));
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });
        (base, seen)
    }

    fn a_hook() -> Hook {
        Hook {
            token: "123456:ABC-def".to_owned(),
            secret: "long_secret-1".to_owned(),
            url: "https://abc.lambda-url.on.aws/v1/channels/telegram/webhook".to_owned(),
        }
    }

    #[tokio::test]
    async fn register_posts_the_address_and_the_secret_to_set_webhook() {
        let (base, seen) = fake_telegram(r#"{"ok":true,"result":true}"#).await;
        register(&a_hook(), Some(&base)).await.unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].contains("/bot123456:ABC-def/setWebhook"), "{}", seen[0]);
        assert!(seen[0].contains("https://abc.lambda-url.on.aws/v1/channels/telegram/webhook"), "{}", seen[0]);
        assert!(seen[0].contains("\"secret_token\":\"long_secret-1\""), "{}", seen[0]);
    }

    #[tokio::test]
    async fn register_fails_without_leaking_the_token() {
        let (base, _) = fake_telegram(r#"{"ok":false,"error_code":401,"description":"Unauthorized"}"#).await;
        let error = register(&a_hook(), Some(&base)).await.unwrap_err();
        assert!(!error.contains("123456:ABC-def"), "{error}");
        let bad = Hook { secret: "has space".to_owned(), ..a_hook() };
        assert!(register(&bad, Some(&base)).await.is_err());
    }

    #[tokio::test]
    async fn unregister_removes_only_a_webhook_that_points_at_the_function() {
        let ours = r#"{"ok":true,"result":{"url":"https://abc.lambda-url.on.aws/v1/channels/telegram/webhook"}}"#;
        let (base, seen) = fake_telegram(ours).await;
        assert!(unregister("123456:ABC-def", "https://abc.lambda-url.on.aws/", Some(&base)).await.unwrap());
        assert!(seen.lock().unwrap().iter().any(|line| line.contains("deleteWebhook")));

        let (base, seen) = fake_telegram(r#"{"ok":true,"result":{"url":"https://agent.example.com/hook"}}"#).await;
        assert!(!unregister("123456:ABC-def", "https://abc.lambda-url.on.aws/", Some(&base)).await.unwrap());
        assert!(!seen.lock().unwrap().iter().any(|line| line.contains("deleteWebhook")));

        let (base, _) = fake_telegram(r#"{"ok":true,"result":{"url":""}}"#).await;
        assert!(!unregister("123456:ABC-def", "https://abc.lambda-url.on.aws/", Some(&base)).await.unwrap());
    }
}
