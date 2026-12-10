//! Messaging channels of `graphrt serve` (`--channel KIND=WORKFLOW`, cargo
//! features `channel-telegram`, `channel-whatsapp`, `channel-slack` and
//! `channel-teams`): a customer writes on Telegram, WhatsApp, Slack or Teams,
//! the workflow runs, and the answer goes back on the same channel, with one
//! conversation per customer (per thread on Slack and Teams).
//!
//! What the channel itself needs (payloads, signatures, formatting, sending) is
//! the `graphrt-channel` crate. This module is the host around it:
//!
//! - **One conversation per channel and customer**, in the server's
//!   conversation store. Its id is `ch-<channel>-<chat>`, the run's user is
//!   `<channel>:<customer>`.
//! - **One turn at a time.** While a run of a conversation executes, further
//!   messages of that customer wait, and go into the next turn together.
//! - **Answers leave when a run ends**, whoever started or resumed it
//!   ([`Channels::run_ended`], called by the run's driver). So an answer that an
//!   approval in the inbox released, or a run resumed after a restart, still
//!   reaches the customer.
//! - **A paused run asks.** A question to the customer (`--user-resume`) is sent
//!   to them and their next message answers it. Anything else (a tool approval,
//!   a form) waits for the team: the customer is told, and the request is in the
//!   approvals inbox and with the channel's `approvers`.
//! - **Limits.** Each message id is handled once, each customer has a rate
//!   limit, each channel a budget, and senders can be restricted to a list.
//!
//! A delivery is acknowledged before anything runs: nothing here is awaited by
//! the webhook's answer or the polling loop.

pub mod config;
#[cfg(feature = "files")]
mod form;
mod keep;
mod links;
#[cfg(feature = "notify")]
pub mod notify;
mod reply;
mod rich;
mod routes;
#[cfg(feature = "channel-slack")]
mod slack;
#[cfg(feature = "channel-teams")]
mod teams;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use graphrt_channel::{Button, Channel, ChannelError, ChannelKind, ChatKind, InboundEvent, InboundMessage};
use graphrt_core::Value;
use graphrt_core::store::{RunFilter, RunRecord, RunStatus, now_ms};
use sha2::{Digest, Sha256};

pub use config::{ChannelConfig, Credentials, Defaults, Language, Mode};
/// The token the buttons of an approval carry, for hosts and tests that need to say which request a tap is for.
pub use reply::approval_token;

/// The start inputs of a served workflow, as a channel needs them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StartInputs {
    /// Every start input.
    pub declared: Vec<String>,
    /// Those a run cannot start without (required, no default).
    pub required: Vec<String>,
}
pub(crate) use routes::routes;

use crate::approvals::{Request, requests_of};
use crate::conversations::{ChannelLink, Conversation, Role};
use crate::error::CliError;
use crate::serve::{AppState, ChannelTurn, TurnRefused};
use crate::user_auth::rate_limit::UserRateLimiter;

/// Prefix of the conversation ids of channel conversations.
const CONVERSATION_PREFIX: &str = "ch-";
/// Message ids remembered to drop redeliveries.
const SEEN_CAP: usize = 20_000;
/// Messages of one customer that wait while their run executes.
const MAX_QUEUED: usize = 20;
/// Bytes of one turn's text. Channels cap a message at 4096 characters.
const MAX_TURN_BYTES: usize = 16 * 1024;
/// Files of one turn.
const MAX_TURN_FILES: usize = 8;
/// How long the typing sign is kept up for one run.
const MAX_TYPING: Duration = Duration::from_secs(10 * 60);
/// How long a turn waits for its first typing sign before the run starts anyway.
const FIRST_SIGN_WAIT: Duration = Duration::from_secs(3);
/// The least time between two notices of the same kind to one customer.
const NOTICE_INTERVAL: Duration = Duration::from_secs(60);
/// Conversations remembered at once before the ones at rest are dropped.
const MAX_CHATS: usize = 10_000;
/// How long one long polling call waits.
#[cfg(feature = "channel-telegram")]
const POLL_WAIT_SECS: u64 = 25;

/// Whether `session_id` is the id of a channel conversation.
pub fn is_channel_conversation(session_id: &str) -> bool {
    session_id.starts_with(CONVERSATION_PREFIX)
}

/// The conversation id of `chat_id` on the channel `name`. A chat id longer
/// than 80 characters (a Teams conversation) keeps its start and gets a digest
/// of the whole, so two long ids never share a conversation.
fn conversation_id(name: &str, chat_id: &str) -> String {
    let safe = |text: &str| -> String {
        text.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect()
    };
    if chat_id.chars().count() <= 80 {
        return format!("{CONVERSATION_PREFIX}{name}-{}", safe(chat_id));
    }
    let start: String = chat_id.chars().take(56).collect();
    let digest = Sha256::digest(chat_id.as_bytes());
    format!("{CONVERSATION_PREFIX}{name}-{}-{}", safe(&start), crate::hex::to_hex(digest.get(..8).unwrap_or_default()))
}

/// The run id of the message `message_id` on the channel `name`: the same for
/// a redelivery, so the run store refuses to start it twice.
fn run_id(name: &str, message_id: &str) -> String {
    let digest = Sha256::digest(message_id.as_bytes());
    format!("chn-{name}-{}", crate::hex::to_hex(digest.get(..12).unwrap_or_default()))
}

/// One connected channel.
pub(crate) struct Bot {
    config: ChannelConfig,
    channel: Arc<dyn Channel>,
    #[cfg(feature = "channel-telegram")]
    telegram: Option<graphrt_channel::telegram::TelegramBot>,
    #[cfg(feature = "channel-whatsapp")]
    whatsapp: Option<graphrt_channel::whatsapp::WhatsAppCloud>,
    #[cfg(feature = "channel-slack")]
    slack_socket: Option<graphrt_channel::slack::SocketMode>,
    #[cfg(feature = "channel-teams")]
    teams: Option<teams::Teams>,
    per_customer: Option<UserRateLimiter>,
    budget: Option<UserRateLimiter>,
}

impl std::fmt::Debug for Bot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bot").field("name", &self.config.name).field("kind", &self.config.kind).finish_non_exhaustive()
    }
}

impl Bot {
    /// A bot of `config` that sends through `channel`, with the limits of its config.
    fn new(config: ChannelConfig, channel: Arc<dyn Channel>) -> Self {
        let limiter = |per_minute: u32| (per_minute > 0).then(|| UserRateLimiter::per_minute(per_minute));
        Self {
            per_customer: limiter(config.rate_limit),
            budget: limiter(config.budget),
            config,
            channel,
            #[cfg(feature = "channel-telegram")]
            telegram: None,
            #[cfg(feature = "channel-whatsapp")]
            whatsapp: None,
            #[cfg(feature = "channel-slack")]
            slack_socket: None,
            #[cfg(feature = "channel-teams")]
            teams: None,
        }
    }

    fn name(&self) -> &str {
        &self.config.name
    }

    /// Send a rich message where the channel draws cards, else its text.
    /// Returns whether it was sent.
    async fn say_rich(&self, chat_id: &str, message: &graphrt_channel::RichMessage) -> bool {
        self.say_rich_ids(chat_id, message).await.is_some()
    }

    /// [`Self::say_rich`], returning the channel's ids of the messages sent, or `None` when it failed.
    async fn say_rich_ids(&self, chat_id: &str, message: &graphrt_channel::RichMessage) -> Option<Vec<String>> {
        if !self.channel.draws_cards() {
            return self.say_ids(chat_id, &message.markdown(), &message.all_buttons()).await;
        }
        if message.is_empty() {
            return Some(Vec::new());
        }
        match self.channel.send_rich(chat_id, message).await {
            Ok(ids) => Some(ids),
            Err(error) => {
                eprintln!("warning: channel `{}`: a message was not sent: {error}", self.name());
                None
            }
        }
    }

    /// The path Telegram or Meta posts to.
    fn webhook_path(&self) -> String {
        format!("/v1/channels/{}/webhook", self.config.name)
    }

    /// Send `markdown`, logging a failure. Returns whether it was sent.
    async fn say(&self, chat_id: &str, markdown: &str, buttons: &[Button]) -> bool {
        self.say_ids(chat_id, markdown, buttons).await.is_some()
    }

    /// [`Self::say`], returning the channel's ids of the messages sent, or `None` when it failed.
    async fn say_ids(&self, chat_id: &str, markdown: &str, buttons: &[Button]) -> Option<Vec<String>> {
        if markdown.trim().is_empty() {
            return Some(Vec::new());
        }
        match self.channel.send_text(chat_id, markdown, buttons).await {
            Ok(ids) => Some(ids),
            Err(error) => {
                eprintln!("warning: channel `{}`: a message was not sent: {error}", self.name());
                None
            }
        }
    }
}

/// What the server remembers of one conversation while it runs.
#[derive(Default)]
struct Chat {
    /// A turn is being worked on.
    busy: bool,
    /// Messages that arrived meanwhile.
    queue: Vec<InboundMessage>,
    typing: Option<tokio::task::JoinHandle<()>>,
    /// The numbered choices of the last answer.
    choices: Vec<reply::Choice>,
    /// When the customer was last told to wait or slow down.
    last_notice: Option<Instant>,
}

/// Said to an approver who taps a button of a request that was answered, expired or stopped.
/// Whether a typed `text` (or the id of a tapped button) says something `pending` can take: a choice
/// of it, a value for its one field, or the start of its form.
fn reply_fits(pending: &Pending, text: &str, choice: Option<&str>) -> bool {
    pending.question.answer(text, choice).is_some()
}

const ALREADY_ANSWERED: &str = "This request was already answered, or it is closed.";
/// How long a question message is remembered as one (a reply to it in that time is answered with
/// "already answered" instead of being taken for an ordinary message), and how long a form
/// of a request without a time limit waits for its next field.
const NOTE_RETENTION_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// How long a form past its time is kept, so that its approver's next message is told the time has
/// passed instead of nothing.
const FORM_GRACE_MS: u64 = 24 * 60 * 60 * 1000;
const TIMED_OUT: &str = "The time for this form has passed, so nothing was sent. If the request is still open, tap its \
                         button again, or answer it in the approvals inbox.";

/// Whether the time limit of the request of `pending` has passed.
fn timed_out(pending: &Pending) -> bool {
    pending.request.expires_ms.is_some_and(|until| now_ms() >= until)
}

/// What is kept of a form while it waits for the next message.
fn stored_form(session: &FormSession) -> keep::StoredForm {
    let (values, index) = session.run.progress();
    keep::StoredForm {
        token: session.pending.token.clone(),
        run_id: session.pending.run_id.clone(),
        values: values.clone(),
        index,
        // As long as its request lasts. A request without a limit may be over without anyone telling
        // the chat (a run of the API), so a form nobody touches for a week is forgotten.
        until_ms: Some(
            session.pending.request.expires_ms.unwrap_or_else(|| now_ms().saturating_add(NOTE_RETENTION_MS)),
        ),
    }
}
/// Paused runs looked at per page, and pages, when a tap's request is not in memory.
const LOOKUP_PAGE: usize = 100;
const MAX_LOOKUP_PAGES: usize = 20;

/// `text` as one line, which is what a template parameter must be: no line
/// breaks, no emphasis marks, and short enough for one.
#[cfg(feature = "channel-whatsapp")]
fn template_text(text: &str) -> String {
    let line = text.replace('*', "").split_whitespace().collect::<Vec<_>>().join(" ");
    line.chars().take(900).collect()
}

/// A request an approver may answer in the channel.
#[derive(Clone, Debug)]
struct Pending {
    run_id: String,
    key: String,
    /// What the buttons of this request carry ([`reply::approval_token`]).
    token: String,
    /// The start of the token, written in the message: what a typed answer names the request by.
    code: String,
    question: reply::Question,
    /// Which run and customer, shown above the question.
    heading: String,
    /// The request itself, for a channel that draws its card.
    request: Request,
}

/// An approver filling in a form in the chat: the request, and the answers so far.
#[derive(Debug)]
struct FormSession {
    pending: Pending,
    run: form::FormRun,
}

/// What a typed message of an approver is, decided from what is in memory.
enum Typed {
    /// Not for approvals: an ordinary message.
    Ignore,
    /// A reply in the form the approver is filling in.
    Session,
    /// A message that names a request by its code. `rest` is what follows the code.
    Coded { pending: Pending, rest: String },
    /// Names a code that is not in memory: the store may know it.
    Lookup { code: String, rest: String },
    /// Answers the one request that waits.
    Bare { pending: Pending },
    /// Could answer any of several requests: ask which.
    Ambiguous,
    /// Nothing waits that it fits: tell how to answer.
    Hint,
}

#[derive(Default)]
struct Seen {
    ids: HashSet<String>,
    order: VecDeque<String>,
}

/// The messaging channels of a server.
pub struct Channels {
    bots: Vec<Arc<Bot>>,
    /// The address clients reach the server at, for webhook registration.
    public_url: Option<String>,
    /// The customer answers the questions of their own runs (`--user-resume`).
    customer_answers: bool,
    state: OnceLock<Weak<AppState>>,
    chats: Mutex<HashMap<String, Chat>>,
    seen: Mutex<Seen>,
    /// By channel and approver: the requests they may answer, oldest first.
    approvals: Mutex<HashMap<(String, String), VecDeque<Pending>>>,
    /// By channel and approver: the form they are filling in, if any.
    forms: Mutex<HashMap<(String, String), FormSession>>,
    /// The approvers whose half-filled form was looked for in the store since this server started.
    restored: Mutex<HashSet<(String, String)>>,
    /// Held while a form changes (a step of it, its restoring), so that its messages are taken one at a time.
    form_gate: tokio::sync::Mutex<()>,
    /// By channel and approver: when they last wrote, the start of WhatsApp's
    /// 24 hour window in which a question can reach them as plain buttons.
    #[cfg(feature = "channel-whatsapp")]
    approver_windows: Mutex<HashMap<(String, String), u64>>,
    /// Download links of files shared in a chat that cannot take them.
    #[cfg(feature = "files")]
    links: links::Links,
}

impl std::fmt::Debug for Channels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Channels").field("bots", &self.bots).finish_non_exhaustive()
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The HTTP client of all channels. No redirects: an API never needs one, and
/// a request carries a credential.
fn http_client() -> Result<reqwest::Client, CliError> {
    graphrt_util::client::ClientOptions::new()
        .connect_timeout(Duration::from_secs(10))
        .no_redirects()
        .user_agent(concat!("graphrt/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| CliError::failed(format!("cannot build the HTTP client of the channels: {}", e.message())))
}

#[cfg_attr(not(any(feature = "channel-telegram", feature = "channel-whatsapp")), allow(unused_variables))]
fn connect(config: ChannelConfig, http: &reqwest::Client) -> Result<Bot, CliError> {
    let refused = |error: ChannelError| CliError::usage(format!("channel `{}`: {error}", config.name));
    match &config.credentials {
        #[cfg(feature = "channel-telegram")]
        Credentials::Telegram { token, .. } => {
            let mut bot = graphrt_channel::telegram::TelegramBot::new(http.clone(), token.clone()).map_err(refused)?;
            if let Some(base) = &config.api_base {
                bot = bot.with_base_url(base);
            }
            let channel: Arc<dyn Channel> = Arc::new(bot.clone());
            Ok(Bot { telegram: Some(bot), ..Bot::new(config, channel) })
        }
        #[cfg(feature = "channel-whatsapp")]
        Credentials::WhatsApp { access_token, phone_number_id, api_version, .. } => {
            let mut cloud =
                graphrt_channel::whatsapp::WhatsAppCloud::new(http.clone(), phone_number_id, access_token.clone())
                    .map_err(refused)?;
            if let Some(base) = &config.api_base {
                cloud = cloud.with_base_url(base);
            }
            if let Some(version) = api_version {
                cloud = cloud.with_api_version(version).map_err(refused)?;
            }
            let channel: Arc<dyn Channel> = Arc::new(cloud.clone());
            Ok(Bot { whatsapp: Some(cloud), ..Bot::new(config, channel) })
        }
        #[cfg(feature = "channel-slack")]
        Credentials::Slack { .. } => slack::connect(config, http),
        #[cfg(feature = "channel-teams")]
        Credentials::Teams { .. } => teams::connect(config, http),
        #[allow(unreachable_patterns)]
        _ => Err(CliError::usage(format!(
            "channel `{}`: `{}` is not built into this binary (cargo feature `channel-{}`)",
            config.name, config.kind, config.kind
        ))),
    }
}

impl Channels {
    /// The channels of `configs`. `serves` tells whether a workflow is served,
    /// `public_url` is the address clients reach the server at and
    /// `customer_answers` whether a customer answers the questions of their own
    /// runs (`--user-resume`).
    ///
    /// @returns `None` without any channel.
    /// @throws CliError (usage) - A channel of a workflow that is not served, or unusable credentials.
    pub fn new(
        configs: Vec<ChannelConfig>,
        start_inputs: impl Fn(&str) -> Option<StartInputs>,
        public_url: Option<String>,
        customer_answers: bool,
    ) -> Result<Option<Self>, CliError> {
        if configs.is_empty() {
            return Ok(None);
        }
        let http = http_client()?;
        let mut bots = Vec::with_capacity(configs.len());
        for mut config in configs {
            // A channel that only sends notifications runs no workflow.
            if !config.workflow.is_empty() {
                let Some(inputs) = start_inputs(&config.workflow) else {
                    return Err(CliError::usage(format!(
                        "channel `{}` names workflow `{}`, which is not served",
                        config.name, config.workflow
                    )));
                };
                config.input = config::message_input(&config, &inputs.required, Some(inputs.declared))?;
            }
            bots.push(Arc::new(connect(config, &http)?));
        }
        Ok(Some(Self {
            bots,
            public_url,
            customer_answers,
            state: OnceLock::new(),
            chats: Mutex::new(HashMap::new()),
            seen: Mutex::new(Seen::default()),
            approvals: Mutex::new(HashMap::new()),
            forms: Mutex::new(HashMap::new()),
            restored: Mutex::new(HashSet::new()),
            form_gate: tokio::sync::Mutex::new(()),
            #[cfg(feature = "channel-whatsapp")]
            approver_windows: Mutex::new(HashMap::new()),
            #[cfg(feature = "files")]
            links: links::Links::default(),
        }))
    }

    /// Lines for the startup banner.
    pub fn describe(&self) -> Vec<String> {
        self.bots
            .iter()
            .map(|bot| {
                let config = &bot.config;
                let how = match (config.kind, config.mode) {
                    (ChannelKind::Telegram, Mode::Polling) => "long polling, no public address needed".to_owned(),
                    (_, Mode::Socket) => "Socket Mode, no public address needed".to_owned(),
                    _ => format!("webhook at {}", bot.webhook_path()),
                };
                let workflow = if config.workflow.is_empty() { "notifications only" } else { &config.workflow };
                let notify = if config.notify.is_empty() {
                    String::new()
                } else {
                    format!(", notifies {} target(s)", config.notify.len())
                };
                let who = if config.allow.is_empty() {
                    String::new()
                } else {
                    format!(", {} allowed sender(s)", config.allow.len())
                };
                let input =
                    config.input.as_deref().map(|input| format!(", message into `{input}`")).unwrap_or_default();
                format!("channel `{}` ({}) -> {workflow} ({how}{who}{input}{notify})", config.name, config.kind)
            })
            .collect()
    }

    fn state(&self) -> Option<Arc<AppState>> {
        self.state.get().and_then(Weak::upgrade)
    }

    /// Delete the notes of question messages that ran out, once, when the server starts.
    fn sweep_notes(&self) {
        let Some(keep) = self.keep() else { return };
        let channels: Vec<String> = self.bots.iter().map(|bot| bot.name().to_owned()).collect();
        graphrt_core::task::spawn(async move {
            for channel in &channels {
                let swept = keep
                    .sweep_questions(channel, now_ms())
                    .await
                    .and(keep.sweep_forms(channel, now_ms().saturating_sub(FORM_GRACE_MS)).await);
                if let Err(error) = swept {
                    eprintln!("warning: channel `{channel}`: old notes of questions could not be deleted: {error}");
                }
            }
        });
    }

    fn bot(&self, name: &str) -> Option<&Arc<Bot>> {
        self.bots.iter().find(|bot| bot.name() == name)
    }

    /// Begin receiving: poll Telegram, or register its webhook. Call once the
    /// state is shared. Channels keep the state weakly, so they never keep a
    /// server alive.
    pub fn start(self: &Arc<Self>, state: &Arc<AppState>) {
        if self.state.set(Arc::downgrade(state)).is_err() {
            return;
        }
        self.sweep_notes();
        for bot in &self.bots {
            #[cfg(feature = "channel-telegram")]
            if let Some(telegram) = bot.telegram.clone() {
                let (channels, bot) = (Arc::clone(self), Arc::clone(bot));
                graphrt_core::task::spawn(async move {
                    match bot.config.mode {
                        Mode::Polling => channels.poll(&bot, &telegram).await,
                        Mode::Webhook => channels.register_webhook(&bot, &telegram).await,
                        // Refused by the configuration: Telegram has no socket.
                        Mode::Socket => {}
                    }
                });
            }
            #[cfg(feature = "channel-slack")]
            slack::start(self, bot);
            #[cfg(feature = "channel-teams")]
            teams::start(self, bot);
            #[cfg(feature = "channel-whatsapp")]
            if bot.whatsapp.is_some() {
                let address = self.public_url.as_deref().unwrap_or("https://<your address>");
                eprintln!(
                    "channel `{}`: set the webhook of the WhatsApp app to {address}{} with your verify token, \
                     and subscribe it to `messages`",
                    bot.name(),
                    bot.webhook_path()
                );
            }
        }
    }

    /// Tell Telegram where to post updates, when the server knows its own address.
    #[cfg(feature = "channel-telegram")]
    async fn register_webhook(&self, bot: &Bot, telegram: &graphrt_channel::telegram::TelegramBot) {
        let Credentials::Telegram { webhook_secret: Some(secret), .. } = &bot.config.credentials else { return };
        let Some(public_url) = &self.public_url else {
            eprintln!(
                "channel `{}`: webhook mode, but the server does not know its public address. Start it with \
                 --public-url https://<your address>, or register {} with Telegram yourself (setWebhook)",
                bot.name(),
                bot.webhook_path()
            );
            return;
        };
        let url = format!("{public_url}{}", bot.webhook_path());
        match telegram.set_webhook(&url, secret).await {
            Ok(()) => eprintln!("channel `{}`: Telegram posts updates to {url}", bot.name()),
            Err(error) => eprintln!("warning: channel `{}`: the webhook was not registered: {error}", bot.name()),
        }
    }

    /// Long polling: ask Telegram for updates until the server stops.
    #[cfg(feature = "channel-telegram")]
    async fn poll(self: &Arc<Self>, bot: &Arc<Bot>, telegram: &graphrt_channel::telegram::TelegramBot) {
        // A webhook left from an earlier setup would make every polling call fail.
        match telegram.webhook_url().await {
            Ok(Some(_)) => match telegram.delete_webhook().await {
                Ok(()) => eprintln!("channel `{}`: removed the bot's webhook, this server polls instead", bot.name()),
                Err(error) => eprintln!("warning: channel `{}`: cannot remove the bot's webhook: {error}", bot.name()),
            },
            Ok(None) => {}
            Err(error) => eprintln!("warning: channel `{}`: {error}", bot.name()),
        }
        let mut offset = None;
        let mut pause = Duration::from_secs(1);
        loop {
            let Some(state) = self.state() else { return };
            if state.is_draining() {
                return;
            }
            drop(state);
            match telegram.get_updates(offset, POLL_WAIT_SECS).await {
                Ok(updates) => {
                    pause = Duration::from_secs(1);
                    for update in &updates {
                        let parsed = graphrt_channel::telegram::parse_update(update);
                        if let Some(update_id) = parsed.update_id {
                            offset = Some(update_id.saturating_add(1));
                        }
                        self.receive(bot, parsed.event);
                    }
                }
                Err(ChannelError::Api { status: 401 | 404, .. }) => {
                    eprintln!(
                        "error: channel `{}`: Telegram refused the bot token. The channel is off until the server \
                         restarts with a valid one",
                        bot.name()
                    );
                    return;
                }
                Err(error) => {
                    eprintln!("warning: channel `{}`: {error}. Trying again in {} s", bot.name(), pause.as_secs());
                    tokio::time::sleep(pause).await;
                    pause = (pause * 2).min(Duration::from_secs(60));
                }
            }
        }
    }

    /// Whether `id` is seen for the first time on `bot`.
    fn first_time(&self, bot: &Bot, id: &str) -> bool {
        let key = format!("{}\n{id}", bot.name());
        let mut seen = locked(&self.seen);
        if !seen.ids.insert(key.clone()) {
            return false;
        }
        seen.order.push_back(key);
        if seen.order.len() > SEEN_CAP
            && let Some(oldest) = seen.order.pop_front()
        {
            seen.ids.remove(&oldest);
        }
        true
    }

    /// Whether a notice may be sent to this conversation now: at most one per
    /// minute, so a flood of messages is not answered with a flood.
    fn may_notify(&self, conversation: &str) -> bool {
        let mut chats = locked(&self.chats);
        let now = Instant::now();
        if chats.len() >= MAX_CHATS {
            // Senders over their limit leave an entry each: drop the ones at rest.
            chats.retain(|_, chat| {
                chat.busy || chat.last_notice.is_some_and(|last| now.duration_since(last) < NOTICE_INTERVAL)
            });
        }
        let chat = chats.entry(conversation.to_owned()).or_default();
        if chat.last_notice.is_some_and(|last| now.duration_since(last) < NOTICE_INTERVAL) {
            return false;
        }
        chat.last_notice = Some(now);
        true
    }

    fn notify(self: &Arc<Self>, bot: &Arc<Bot>, chat_id: &str, conversation: &str, text: &str) {
        if !self.may_notify(conversation) {
            return;
        }
        let (bot, chat_id, text) = (Arc::clone(bot), chat_id.to_owned(), text.to_owned());
        let busy = crate::serve::hold::Busy::hold();
        graphrt_core::task::spawn(async move {
            let _busy = busy;
            bot.say(&chat_id, &text, &[]).await;
        });
    }

    /// Take what a channel delivered. Returns at once: the work happens in the background.
    pub(crate) fn receive(self: &Arc<Self>, bot: &Arc<Bot>, event: InboundEvent) {
        match event {
            InboundEvent::Message(message) => self.on_message(bot, *message),
            InboundEvent::Status(status) => {
                if let Some(error) = status.error {
                    eprintln!("warning: channel `{}`: a message was not delivered: {error}", bot.name());
                }
            }
            _ => {}
        }
    }

    fn on_message(self: &Arc<Self>, bot: &Arc<Bot>, message: InboundMessage) {
        let config = &bot.config;
        if !self.first_time(bot, &message.id) {
            return;
        }
        if message.chat_kind == ChatKind::Group && !config.groups {
            return;
        }
        if !config.allow.is_empty() && !config.allow.contains(&message.customer.id) {
            eprintln!("channel `{}`: ignored a message of a sender that is not in `allow`", bot.name());
            return;
        }
        let approver = message.chat_kind == ChatKind::Private && config.approvers.contains(&message.customer.id);
        #[cfg(feature = "channel-whatsapp")]
        if approver {
            self.note_inbound(bot, &message.customer.id);
        }
        // A tap on the button of an approval answers that approval, and only an approver may tap it.
        if let Some((token, number)) = message.choice.as_deref().and_then(reply::parse_bound) {
            if !approver {
                eprintln!("channel `{}`: ignored a tap on an approval from someone who is not an approver", bot.name());
                return;
            }
            let (channels, bot, token) = (Arc::clone(self), Arc::clone(bot), token.to_owned());
            let busy = crate::serve::hold::Busy::hold();
            graphrt_core::task::spawn(async move {
                let _busy = busy;
                channels.answer_bound(&bot, &message, &token, number).await;
            });
            return;
        }
        if approver {
            let (channels, bot) = (Arc::clone(self), Arc::clone(bot));
            let busy = crate::serve::hold::Busy::hold();
            graphrt_core::task::spawn(async move {
                let _busy = busy;
                channels.approver_message(&bot, message).await;
            });
            return;
        }
        self.customer_message(bot, message);
    }

    /// A message of an approver: an answer to one of their requests, or an ordinary message.
    async fn approver_message(self: &Arc<Self>, bot: &Arc<Bot>, message: InboundMessage) {
        if self.restore_form(bot, &message.customer.id).await {
            bot.say(&message.chat_id, TIMED_OUT, &[]).await;
            return;
        }
        if self.carry_reply(bot, &message).await {
            return;
        }
        if matches!(self.route_typed(bot, &message), Typed::Ignore) {
            self.customer_message(bot, message);
            return;
        }
        if message.choice.is_some() && bot.config.kind != ChannelKind::Telegram {
            // Slack and Teams mark the tapped buttons as answered. Best effort.
            let _marked = bot.channel.typing(&message).await;
        }
        self.carry_typed(bot, &message).await;
    }

    /// A message that is not an answer to an approval: the customer's, handed to the channel's workflow.
    fn customer_message(self: &Arc<Self>, bot: &Arc<Bot>, message: InboundMessage) {
        let config = &bot.config;
        if config.workflow.is_empty() {
            // A channel that only sends notifications answers approvers, nobody else.
            return;
        }
        let conversation = conversation_id(bot.name(), &message.chat_id);
        let now = Instant::now();
        // The customer's own limit first: a customer over it does not use up the budget.
        if bot.per_customer.as_ref().is_some_and(|limiter| limiter.check(&conversation, now).is_err()) {
            self.notify(bot, &message.chat_id, &conversation, &config.messages.slow_down);
            return;
        }
        if bot.budget.as_ref().is_some_and(|budget| budget.check("", now).is_err()) {
            self.notify(bot, &message.chat_id, &conversation, &config.messages.busy);
            return;
        }
        {
            let mut chats = locked(&self.chats);
            let chat = chats.entry(conversation.clone()).or_default();
            if chat.busy {
                if chat.queue.len() < MAX_QUEUED {
                    chat.queue.push(message);
                }
                return;
            }
            chat.busy = true;
        }
        self.spawn_turn(bot, conversation, vec![message]);
    }

    fn spawn_turn(self: &Arc<Self>, bot: &Arc<Bot>, conversation: String, messages: Vec<InboundMessage>) {
        let (channels, bot) = (Arc::clone(self), Arc::clone(bot));
        // Held until the turn's run is tracked (or the turn ended without one).
        let busy = crate::serve::hold::Busy::hold();
        graphrt_core::task::spawn(async move {
            let running = channels.turn(&bot, &conversation, messages).await;
            drop(busy);
            if !running {
                channels.release(&bot, &conversation);
            }
        });
    }

    /// The conversation is free again: stop the typing sign and start the turn
    /// of what arrived meanwhile.
    fn release(self: &Arc<Self>, bot: &Arc<Bot>, conversation: &str) {
        let queued = {
            let mut chats = locked(&self.chats);
            let Some(chat) = chats.get_mut(conversation) else { return };
            if let Some(typing) = chat.typing.take() {
                typing.abort();
            }
            let queued = std::mem::take(&mut chat.queue);
            chat.busy = !queued.is_empty();
            // Nothing left to remember about a conversation at rest.
            let recent = chat.last_notice.is_some_and(|last| last.elapsed() < NOTICE_INTERVAL);
            if !chat.busy && chat.choices.is_empty() && !recent {
                chats.remove(conversation);
            }
            queued
        };
        if !queued.is_empty() {
            self.spawn_turn(bot, conversation.to_owned(), queued);
        }
    }

    /// Show the first typing sign of a turn, before its run starts. Awaited,
    /// not left to [`Channels::keep_typing`]: that task stops when the run
    /// ends, and a quick run would end it before the sign went out. The sign
    /// also answers a Telegram tap (the button spins until then) and marks a
    /// WhatsApp message as read, so it must not be lost, and it must not reach
    /// the customer after the answer. Bounded, so a slow channel only delays it.
    async fn show_typing(bot: &Bot, message: &InboundMessage) {
        // Best effort: the answer does not depend on it.
        let _shown = tokio::time::timeout(FIRST_SIGN_WAIT, bot.channel.typing(message)).await;
    }

    /// Keep the typing sign up while the run works, after [`Channels::show_typing`] showed it first.
    fn keep_typing(&self, bot: &Arc<Bot>, conversation: &str, message: InboundMessage) {
        let every = match bot.config.kind {
            ChannelKind::Telegram => Some(Duration::from_secs(4)),
            ChannelKind::Teams => Some(Duration::from_secs(3)),
            // Slack shows no typing sign: the first call marked a tapped button, nothing more to do.
            ChannelKind::Slack => None,
            _ => Some(Duration::from_secs(20)),
        };
        let bot = Arc::clone(bot);
        let mut message = message;
        if bot.config.kind != ChannelKind::Telegram {
            // [`Channels::show_typing`] marked a tapped button already: Slack and Teams mark it once.
            message.choice = None;
            message.reference = None;
        }
        let task = tokio::spawn(async move {
            let started = Instant::now();
            let Some(every) = every else { return };
            loop {
                tokio::time::sleep(every).await;
                if started.elapsed() >= MAX_TYPING {
                    break;
                }
                // Best effort: the answer does not depend on it.
                let _shown = bot.channel.typing(&message).await;
            }
        });
        let mut chats = locked(&self.chats);
        match chats.get_mut(conversation) {
            Some(chat) => {
                if let Some(previous) = chat.typing.replace(task) {
                    previous.abort();
                }
            }
            None => task.abort(),
        }
    }

    /// One turn: the messages of one customer that arrived together.
    ///
    /// @returns Whether a run now executes for the conversation. Its end
    ///   ([`Channels::run_ended`]) then frees the conversation.
    async fn turn(self: &Arc<Self>, bot: &Arc<Bot>, conversation_id: &str, messages: Vec<InboundMessage>) -> bool {
        let Some(state) = self.state() else { return false };
        let (Some(conversations), Some(first)) = (state.conversations().cloned(), messages.first().cloned()) else {
            return false;
        };
        let config = &bot.config;
        let chat_id = first.chat_id.clone();
        let user_id = format!("{}:{}", config.name, first.customer.id);
        let link = ChannelLink {
            name: config.name.clone(),
            kind: config.kind.as_str().to_owned(),
            chat_id: chat_id.clone(),
            customer_name: first.customer.name.clone(),
            last_inbound_ms: now_ms(),
            human: false,
            waiting_run: None,
        };
        let opened =
            conversations.open_channel(conversation_id, &user_id, &config.workflow, config.input.clone(), link).await;
        if let Err(error) = opened {
            eprintln!("warning: channel `{}`: cannot open a conversation: {error}", bot.name());
            bot.say(&chat_id, &config.messages.error, &[]).await;
            return false;
        }
        let name = first.customer.name.clone();
        let touched = conversations
            .change(conversation_id, move |conversation, _| {
                if let Some(link) = &mut conversation.channel {
                    link.last_inbound_ms = now_ms();
                    if name.is_some() {
                        link.customer_name = name.clone();
                    }
                }
            })
            .await;
        let Ok(Some(conversation)) = touched else { return false };
        let link = conversation.channel.clone().unwrap_or_default();

        let mut text = messages.iter().map(|m| m.text.trim()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n");
        if text.len() > MAX_TURN_BYTES {
            let mut cut = MAX_TURN_BYTES;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
        }
        let tapped = messages.iter().rev().find_map(|message| message.choice.clone());

        #[cfg(feature = "channel-telegram")]
        if config.kind == ChannelKind::Telegram
            && let Some((command, _)) = graphrt_channel::telegram::command(&text)
        {
            match command {
                "start" => {
                    bot.say(&chat_id, &config.messages.welcome, &[]).await;
                    return false;
                }
                "new" => {
                    if let Err(error) = conversations.store().delete(conversation_id).await {
                        eprintln!("warning: channel `{}`: cannot delete a conversation: {error}", bot.name());
                    }
                    locked(&self.chats).remove(conversation_id);
                    bot.say(&chat_id, &config.messages.new_conversation, &[]).await;
                    return false;
                }
                _ => {}
            }
        }

        if link.human {
            // A person of the team answers: keep what the customer wrote, start nothing.
            let kept = if text.is_empty() { "[a message without text]".to_owned() } else { text };
            let stored = conversations
                .change(conversation_id, move |conversation, limits| {
                    conversation.add_message(Role::User, &kept, now_ms(), limits);
                })
                .await;
            if let Err(error) = stored {
                eprintln!("warning: channel `{}`: cannot keep a message: {error}", bot.name());
            }
            return false;
        }

        let mut shown = false;
        if let Some(waiting) = &link.waiting_run {
            Self::show_typing(bot, &first).await;
            shown = true;
            match self.answer_question(&state, bot, &conversation, waiting, &text, tapped.as_deref()).await {
                Waiting::Resumed => {
                    self.keep_typing(bot, conversation_id, first);
                    return true;
                }
                Waiting::Told => return false,
                Waiting::Gone => {
                    let cleared = conversations
                        .change(conversation_id, |conversation, _| {
                            if let Some(link) = &mut conversation.channel {
                                link.waiting_run = None;
                            }
                        })
                        .await;
                    if let Err(error) = cleared {
                        eprintln!("warning: channel `{}`: {error}", bot.name());
                    }
                }
            }
        }

        // A number or a tap after an answer with numbered choices means that choice.
        let picked = {
            let chats = locked(&self.chats);
            let choices = chats.get(conversation_id).map(|chat| chat.choices.as_slice()).unwrap_or_default();
            reply::pick(choices, tapped.as_deref().unwrap_or(&text)).map(|choice| choice.title.clone())
        };
        if let Some(title) = picked {
            text = title;
        }

        let attachments: Vec<_> = messages.iter().flat_map(|m| m.attachments.iter().cloned()).collect();
        if text.is_empty() && attachments.is_empty() {
            if messages.iter().any(|message| message.unsupported.is_some()) {
                bot.say(&chat_id, &config.messages.unsupported, &[]).await;
            }
            return false;
        }
        if !shown {
            Self::show_typing(bot, &first).await;
        }
        self.keep_typing(bot, conversation_id, first.clone());
        let files = self.take_files(&state, bot, &chat_id, &user_id, &attachments).await;
        if text.is_empty() && files.is_empty() {
            return false;
        }
        let turn = ChannelTurn {
            run_id: run_id(bot.name(), &first.id),
            conversation,
            message: text,
            user_id,
            files,
            channel: config.kind.as_str().to_owned(),
        };
        match crate::serve::start_channel_turn(&state, turn).await {
            Ok(_) => true,
            // The same message again: its run exists, and answers by itself.
            Err(TurnRefused::Duplicate) => false,
            Err(TurnRefused::Busy) => {
                bot.say(&chat_id, &config.messages.busy, &[]).await;
                false
            }
            Err(TurnRefused::Failed(why)) => {
                eprintln!("warning: channel `{}`: a run did not start: {why}", bot.name());
                bot.say(&chat_id, &config.messages.error, &[]).await;
                false
            }
        }
    }

    /// Fetch what the customer sent into the workspace, as `sys.files` values.
    /// Without a workspace the customer is told files are not taken.
    async fn take_files(
        &self,
        state: &AppState,
        bot: &Bot,
        chat_id: &str,
        user_id: &str,
        attachments: &[graphrt_channel::Attachment],
    ) -> Vec<Value> {
        if attachments.is_empty() {
            return Vec::new();
        }
        let messages = &bot.config.messages;
        #[cfg(feature = "files")]
        if let Some(served) = state.workspace() {
            let view = if served.per_user { served.workspace.scoped(user_id) } else { served.workspace.clone() };
            let mut files = Vec::new();
            for attachment in attachments.iter().take(MAX_TURN_FILES) {
                let download = match bot.channel.download(attachment, bot.config.max_file_bytes).await {
                    Ok(download) => download,
                    Err(ChannelError::TooLarge { .. }) => {
                        bot.say(chat_id, &messages.file_too_large, &[]).await;
                        continue;
                    }
                    Err(error) => {
                        eprintln!("warning: channel `{}`: a file was not fetched: {error}", bot.name());
                        continue;
                    }
                };
                let name = inbox_file_name(download.name.as_deref(), download.mime_type.as_deref());
                // A directory per file: two files of one name never meet, and the name stays the customer's.
                let path = format!("inbox/{}/{:x}/{name}", bot.name(), now_nanos());
                let Ok(path) = graphrt_files::WorkspacePath::parse(&path) else { continue };
                match view.write(&path, download.bytes, false).await {
                    Ok(stored) => files.push(Value::File(Arc::new(view.file_value(&stored)))),
                    Err(error) => {
                        eprintln!("warning: channel `{}`: a file was not kept: {error}", bot.name());
                        bot.say(chat_id, &messages.file_too_large, &[]).await;
                    }
                }
            }
            return files;
        }
        let _ = (state, user_id);
        bot.say(chat_id, &messages.no_files, &[]).await;
        Vec::new()
    }

    /// The customer wrote while the run `run_id` waits.
    async fn answer_question(
        self: &Arc<Self>,
        state: &Arc<AppState>,
        bot: &Arc<Bot>,
        conversation: &Conversation,
        run_id: &str,
        text: &str,
        tapped: Option<&str>,
    ) -> Waiting {
        let record = match state.store().get(run_id).await {
            Ok(Some(record)) if record.status == RunStatus::Paused => record,
            _ => return Waiting::Gone,
        };
        let chat_id = conversation.channel.as_ref().map(|link| link.chat_id.clone()).unwrap_or_default();
        let messages = &bot.config.messages;
        let Some((request, question)) = self.customer_question(bot, &record) else {
            // The team answers this one.
            if self.may_notify(&conversation.id) {
                bot.say(&chat_id, &messages.still_waiting, &[]).await;
            }
            return Waiting::Told;
        };
        let Some(input) = question.answer(text, tapped) else {
            let again = format!("{}\n\n{}", messages.choose, question.text);
            bot.say(&chat_id, &again, &reply::buttons_of(&question.choices)).await;
            return Waiting::Told;
        };
        let inputs = serde_json::Map::from_iter([(request.key.clone(), input)]);
        let answer = crate::serve::resume_detached(state, run_id, inputs).await;
        if answer.status().is_success() {
            return Waiting::Resumed;
        }
        // Answered or expired a moment ago, or the server is busy.
        if answer.status() == axum::http::StatusCode::CONFLICT {
            return Waiting::Gone;
        }
        bot.say(&chat_id, &messages.busy, &[]).await;
        Waiting::Told
    }

    /// The request of a paused run that its customer answers, with its question.
    fn customer_question(&self, bot: &Bot, record: &RunRecord) -> Option<(Request, reply::Question)> {
        if !self.customer_answers {
            return None;
        }
        requests_of(record).into_iter().find_map(|request| {
            // A tool approval is never the customer's to give.
            if request.kind != "human_input" {
                return None;
            }
            let question = reply::question_of(&request, &bot.config.messages);
            question.answerable.then_some((request, question))
        })
    }

    /// An execution ended: its requests leave the approvers' lists, and a run of a channel
    /// conversation has its answer or its question sent to the customer.
    /// Called by the driver of every run, whoever started it.
    pub(crate) fn run_ended(self: &Arc<Self>, record: &RunRecord, files: Vec<graphrt_core::value::File>) {
        // A run of any origin that is over has no request left for an approver to answer.
        if record.status != RunStatus::Paused {
            self.forget_approvals(&record.run_id);
        }
        let Some(conversation) = record.session_id.clone().filter(|id| is_channel_conversation(id)) else { return };
        let (channels, record) = (Arc::clone(self), record.clone());
        let busy = crate::serve::hold::Busy::hold();
        graphrt_core::task::spawn(async move {
            let _busy = busy;
            channels.deliver(&conversation, &record, files).await;
        });
    }

    async fn deliver(
        self: &Arc<Self>,
        conversation_id: &str,
        record: &RunRecord,
        files: Vec<graphrt_core::value::File>,
    ) {
        let Some(state) = self.state() else { return };
        let Some(conversations) = state.conversations().cloned() else { return };
        let Ok(Some(conversation)) = conversations.store().get(conversation_id).await else { return };
        let Some(link) = conversation.channel.clone() else { return };
        let Some(bot) = self.bot(&link.name).cloned() else { return };
        if record.status == RunStatus::Running {
            return;
        }
        let messages = &bot.config.messages;
        // A pause of a shutdown asks nobody: the next server resumes the run.
        let requests = if record.status == RunStatus::Paused { requests_of(record) } else { Vec::new() };
        // The run's state is kept before anything is sent, so that whoever sees
        // what was sent finds it already: a question finds its run waiting for
        // the answer, and an answer finds the approvers' copies of its request gone.
        if record.status != RunStatus::Paused {
            self.forget_approvals(&record.run_id);
        }
        let waiting_run = (!requests.is_empty()).then(|| record.run_id.clone());
        let changed = conversations
            .change(conversation_id, move |conversation, _| {
                if let Some(link) = &mut conversation.channel {
                    link.waiting_run = waiting_run.clone();
                }
            })
            .await;
        if let Err(error) = changed {
            eprintln!("warning: channel `{}`: cannot update a conversation: {error}", bot.name());
        }
        match record.status {
            RunStatus::Succeeded => self.send_answer(&state, &bot, &conversation, &link, record, files).await,
            RunStatus::Paused => {
                if !requests.is_empty() {
                    self.ask(&bot, &conversation, &link, record, &requests).await;
                }
            }
            _ => {
                let expired = record.error.as_deref() == Some(crate::approvals::EXPIRED_REASON);
                let text = if expired { &messages.expired } else { &messages.error };
                self.say_in_window(&bot, &link, text, &[]).await;
            }
        }
        self.release(&bot, conversation_id);
    }

    /// Send free text to the customer of `link`, unless the channel no longer
    /// takes any (WhatsApp, 24 hours after the customer's last message): then
    /// the configured template goes out instead, or nothing.
    async fn say_in_window(&self, bot: &Bot, link: &ChannelLink, markdown: &str, buttons: &[Button]) -> bool {
        #[cfg(feature = "channel-whatsapp")]
        if let Some(cloud) = &bot.whatsapp
            && !graphrt_channel::whatsapp::service_window_open(link.last_inbound_ms, now_ms())
        {
            let Credentials::WhatsApp { reengage_template: Some(template), .. } = &bot.config.credentials else {
                eprintln!(
                    "channel `{}`: an answer was not sent, the customer's last message is older than 24 hours. \
                     It is kept in the conversation. Set `reengage_template` to tell the customer to write again",
                    bot.name()
                );
                return false;
            };
            return match cloud.send_template(&link.chat_id, &template.name, &template.language, &[]).await {
                Ok(_) => false,
                Err(error) => {
                    eprintln!("warning: channel `{}`: the template was not sent: {error}", bot.name());
                    false
                }
            };
        }
        bot.say(&link.chat_id, markdown, buttons).await
    }

    async fn send_answer(
        &self,
        state: &AppState,
        bot: &Bot,
        conversation: &Conversation,
        link: &ChannelLink,
        record: &RunRecord,
        files: Vec<graphrt_core::value::File>,
    ) {
        // The choices are kept before the answer goes out, so that a quick pick of one of them finds them.
        let (sent, said_something) = if bot.channel.draws_cards() {
            let (message, choices) = rich::answer_message(&bot.config.messages, &record.answer, &record.outputs);
            if let Some(chat) = locked(&self.chats).get_mut(&conversation.id) {
                chat.choices = choices;
            }
            (bot.say_rich(&link.chat_id, &message).await, !message.is_empty())
        } else {
            let answer = reply::answer_of(&bot.config.messages, &record.answer, &record.outputs);
            let buttons = reply::buttons_of(&answer.choices);
            let said_something = !answer.text.trim().is_empty();
            if let Some(chat) = locked(&self.chats).get_mut(&conversation.id) {
                chat.choices = answer.choices;
            }
            (self.say_in_window(bot, link, &answer.text, &buttons).await, said_something)
        };
        if !sent && said_something {
            return;
        }
        let mut produced = files;
        for output in record.outputs.values() {
            collect_files(output, 0, &mut produced);
        }
        for file in produced.iter().take(MAX_TURN_FILES) {
            match self.read_file(state, bot, file).await {
                Some(outbound) => {
                    if let Err(error) = bot.channel.send_file(&link.chat_id, &outbound).await {
                        // A chat that takes no file from a bot (a Teams channel) gets a link.
                        #[cfg(feature = "files")]
                        if let Some(url) = self.links.share(self.public_url.as_deref(), bot, file) {
                            bot.say(&link.chat_id, &format!("{}: {url}", file.name), &[]).await;
                            continue;
                        }
                        eprintln!("warning: channel `{}`: a file was not sent: {error}", bot.name());
                    }
                }
                None => {
                    if let Some(url) = file.url.as_deref().filter(|url| url.starts_with("https://")) {
                        bot.say(&link.chat_id, &format!("{}: {url}", file.name), &[]).await;
                    }
                }
            }
        }
    }

    /// The bytes of a file a run produced in the workspace.
    async fn read_file(
        &self,
        state: &AppState,
        bot: &Bot,
        file: &graphrt_core::value::File,
    ) -> Option<graphrt_channel::OutboundFile> {
        #[cfg(feature = "files")]
        {
            let reference = file.reference.as_deref()?;
            let (view, path) = state.workspace()?.workspace.locate_reference(reference)?;
            match view.read_all(&path, bot.config.max_file_bytes).await {
                Ok(bytes) => Some(graphrt_channel::OutboundFile {
                    name: file.name.clone(),
                    mime_type: file.mime_type.clone().unwrap_or_else(|| "application/octet-stream".to_owned()),
                    bytes,
                    caption: None,
                }),
                Err(error) => {
                    eprintln!("warning: channel `{}`: file `{}` was not sent: {error}", bot.name(), file.name);
                    None
                }
            }
        }
        #[cfg(not(feature = "files"))]
        {
            let _ = (state, bot, file);
            None
        }
    }

    /// A run paused for a person: ask the customer, or tell them the team is
    /// asked and hand the request to the approvers.
    async fn ask(
        self: &Arc<Self>,
        bot: &Arc<Bot>,
        conversation: &Conversation,
        link: &ChannelLink,
        record: &RunRecord,
        requests: &[Request],
    ) {
        if let Some((request, question)) = self.customer_question(bot, record) {
            if bot.channel.draws_cards() {
                bot.say_rich(&link.chat_id, &rich::question_message(None, &request, &question, None)).await;
            } else {
                self.say_in_window(bot, link, &question.text, &reply::buttons_of(&question.choices)).await;
            }
            return;
        }
        if self.may_notify(&conversation.id) {
            self.say_in_window(bot, link, &bot.config.messages.waiting, &[]).await;
        }
        let customer = link.customer_name.as_deref().unwrap_or(&link.chat_id);
        let heading = format!("**Approval needed** ({}, customer {customer})", record.workflow);
        let answerable = self.offer(bot, record, requests, &heading, &bot.config.approvers).await;
        if bot.config.approvers.is_empty() || !answerable {
            eprintln!(
                "channel `{}`: run {} waits for a person. Answer it in the approvals inbox (GET /v1/approvals, \
                 or the monitoring page)",
                bot.name(),
                record.run_id
            );
        }
    }

    /// Hand the answerable `requests` of `record` to `approvers`, each shown
    /// under `heading` when it is the first in their list.
    ///
    /// @returns Whether any request can be answered in the channel.
    async fn offer(
        &self,
        bot: &Arc<Bot>,
        record: &RunRecord,
        requests: &[Request],
        heading: &str,
        approvers: &[String],
    ) -> bool {
        let mut answerable = false;
        for request in requests {
            let question = reply::question_of(request, &bot.config.messages);
            if !question.answerable {
                continue;
            }
            answerable = true;
            let token = reply::approval_token(bot.name(), &record.run_id, &request.key, record.epoch);
            let code = reply::short_code(&token);
            let pending = Pending {
                run_id: record.run_id.clone(),
                key: request.key.clone(),
                heading: format!("{heading} (code {code})"),
                code,
                token,
                question,
                request: request.clone(),
            };
            for approver in approvers {
                let first = {
                    let mut approvals = locked(&self.approvals);
                    let queue = approvals.entry((bot.name().to_owned(), approver.clone())).or_default();
                    queue.push_back(pending.clone());
                    queue.len() == 1
                };
                if first {
                    self.show_pending(bot, approver, &pending).await;
                }
            }
        }
        answerable
    }

    /// Show `pending` to `approver`. Every button carries the request's token, so a
    /// tap answers this request and no other. On WhatsApp an approver whose 24 hour
    /// window is closed gets the approval template instead: the one message
    /// WhatsApp lets a business start a chat with.
    async fn show_pending(&self, bot: &Bot, approver: &str, pending: &Pending) {
        // Teams needs a chat opened first; elsewhere the person's id is their chat.
        let chat = match bot.channel.direct_chat(approver).await {
            Ok(chat) => chat,
            Err(error) => {
                eprintln!("warning: channel `{}`: cannot write to an approver: {error}", bot.name());
                return;
            }
        };
        #[cfg(feature = "channel-whatsapp")]
        if let (Some(cloud), Credentials::WhatsApp { approval_template: Some(template), .. }) =
            (&bot.whatsapp, &bot.config.credentials)
            && !self.window_open(bot, approver)
        {
            let payloads: Vec<String> = (1..=template.buttons)
                .map(|number| {
                    let exists = pending.question.choices.iter().any(|choice| choice.number == number);
                    // A button the question has no choice for answers nothing.
                    reply::bound_id(&pending.token, &if exists { number.to_string() } else { "0".to_owned() })
                })
                .collect();
            let text = template_text(&format!("{}\n\n{}", pending.heading, pending.question.text));
            match cloud.send_template_with_buttons(&chat, &template.name, &template.language, &[text], &payloads).await
            {
                Ok(id) => self.note_question(bot, approver, &[id], pending).await,
                Err(error) => {
                    eprintln!("warning: channel `{}`: the approval template was not sent: {error}", bot.name());
                }
            }
            return;
        }
        if bot.channel.draws_cards() {
            let message = rich::question_message(
                Some(&pending.heading),
                &pending.request,
                &pending.question,
                Some(&pending.token),
            );
            if let Some(ids) = bot.say_rich_ids(&chat, &message).await {
                self.note_question(bot, approver, &ids, pending).await;
            }
            return;
        }
        let text = format!("{}\n\n{}", pending.heading, pending.question.text);
        if let Some(ids) =
            bot.say_ids(&chat, &text, &reply::bound_buttons(&pending.question.choices, &pending.token)).await
        {
            self.note_question(bot, approver, &ids, pending).await;
        }
    }

    /// The shared objects of the server's store, where a chat keeps what must outlive a restart.
    fn keep(&self) -> Option<keep::Keep> {
        self.state().map(|state| keep::Keep::new(Arc::clone(state.coordination())))
    }

    /// Note that the messages `ids` sent to `approver` ask `pending`, so that a reply to one of them answers it.
    async fn note_question(&self, bot: &Bot, approver: &str, ids: &[String], pending: &Pending) {
        let Some(keep) = self.keep() else { return };
        if ids.is_empty() {
            return;
        }
        let kept =
            keep.note_question(bot.name(), approver, ids, &pending.token, now_ms().saturating_add(NOTE_RETENTION_MS));
        if let Err(error) = kept.await {
            eprintln!("warning: channel `{}`: a question could not be noted for replies: {error}", bot.name());
        }
    }

    /// A reply (WhatsApp "reply", a Slack thread) to the question message of a request answers that request,
    /// with no code. Returns whether the message was taken as one.
    ///
    /// A reply to a message that is no question of an approval, or to the question of the form the
    /// approver is filling in, is none: the message goes on as any other.
    async fn carry_reply(&self, bot: &Arc<Bot>, message: &InboundMessage) -> bool {
        let Some(replied_to) = message.reply_to.as_deref() else { return false };
        let approver = message.customer.id.as_str();
        let Some(keep) = self.keep() else { return false };
        let token = match keep.question_token(bot.name(), approver, replied_to, now_ms()).await {
            Ok(Some(token)) => token,
            Ok(None) => return false,
            Err(error) => {
                eprintln!("warning: channel `{}`: a reply could not be matched to a question: {error}", bot.name());
                return false;
            }
        };
        let chat = message.chat_id.as_str();
        let filling = locked(&self.forms)
            .get(&(bot.name().to_owned(), approver.to_owned()))
            .is_some_and(|session| session.pending.token == token);
        if filling {
            return false;
        }
        let remembered = self.open_requests(bot, approver).into_iter().find(|pending| pending.token == token);
        let pending = match remembered {
            Some(pending) => Some(pending),
            None => self.locate_pending(bot, &token).await,
        };
        let Some(pending) = pending else {
            bot.say(chat, ALREADY_ANSWERED, &[]).await;
            return true;
        };
        // `a3f2 1` in a reply to the question of a3f2 is the same as `1`.
        let text = message.text.trim();
        let rest = match reply::parse_coded(text) {
            Some((code, rest)) if code == pending.code => rest,
            _ => text,
        };
        if message.choice.is_some() && bot.config.kind != ChannelKind::Telegram {
            let _marked = bot.channel.typing(message).await;
        }
        self.answer_named(bot, message, pending, rest).await;
        true
    }

    /// Take back the form `approver` left halfway before a restart, once per approver and start of the server.
    ///
    /// The form comes back only while its request is still open, its time has not passed, and it
    /// still fits what the request asks. What is not so is deleted.
    ///
    /// @returns Whether the form was dropped because its request's time had passed.
    async fn restore_form(&self, bot: &Bot, approver: &str) -> bool {
        let key = (bot.name().to_owned(), approver.to_owned());
        let _gate = self.form_gate.lock().await;
        if !locked(&self.restored).insert(key.clone()) || locked(&self.forms).contains_key(&key) {
            return false;
        }
        let Some(keep) = self.keep() else { return false };
        let stored = match keep.load_form(bot.name(), approver).await {
            Ok(Some(stored)) => stored,
            Ok(None) => return false,
            Err(error) => {
                eprintln!("warning: channel `{}`: a form left halfway could not be read: {error}", bot.name());
                return false;
            }
        };
        if stored.timed_out(now_ms()) {
            self.forget_form(bot, approver).await;
            return true;
        }
        let found = self.locate_pending(bot, &stored.token).await;
        let run = found
            .as_ref()
            .and_then(|pending| pending.question.form.clone())
            .and_then(|form| form::FormRun::resume(form, stored.values.clone(), stored.index));
        match (found, run) {
            (Some(pending), Some(run)) => {
                locked(&self.forms).insert(key, FormSession { pending, run });
            }
            _ => self.forget_form(bot, approver).await,
        }
        false
    }

    /// Keep the form `approver` is filling in, so that a restart does not lose it.
    async fn keep_form(&self, bot: &Bot, approver: &str, stored: keep::StoredForm) {
        let Some(keep) = self.keep() else { return };
        if let Err(error) = keep.save_form(bot.name(), approver, &stored).await {
            eprintln!("warning: channel `{}`: a form could not be kept for a restart: {error}", bot.name());
        }
    }

    async fn forget_form(&self, bot: &Bot, approver: &str) {
        let Some(keep) = self.keep() else { return };
        if let Err(error) = keep.drop_form(bot.name(), approver).await {
            eprintln!("warning: channel `{}`: a kept form could not be deleted: {error}", bot.name());
        }
    }

    /// Note that `approver` wrote: WhatsApp lets the business answer in plain text for 24 hours.
    #[cfg(feature = "channel-whatsapp")]
    fn note_inbound(&self, bot: &Bot, approver: &str) {
        locked(&self.approver_windows).insert((bot.name().to_owned(), approver.to_owned()), now_ms());
    }

    /// Whether `approver` wrote within WhatsApp's 24 hour window. Unknown (after a restart): no.
    #[cfg(feature = "channel-whatsapp")]
    fn window_open(&self, bot: &Bot, approver: &str) -> bool {
        let windows = locked(&self.approver_windows);
        windows
            .get(&(bot.name().to_owned(), approver.to_owned()))
            .is_some_and(|last| graphrt_channel::whatsapp::service_window_open(*last, now_ms()))
    }

    /// An approver tapped a button of the request `token` stands for, choice `number`.
    ///
    /// The request is looked up by its token, not taken from the front of the
    /// approver's list: a tap on an old message answers that old request, or
    /// finds it gone. After a restart the list is empty and the token is found
    /// among the runs the store holds paused.
    async fn answer_bound(&self, bot: &Arc<Bot>, message: &InboundMessage, token: &str, number: usize) {
        if bot.config.kind != ChannelKind::Telegram {
            // Slack and Teams mark the tapped buttons as answered. Best effort.
            let _marked = bot.channel.typing(message).await;
        }
        let remembered = {
            let approvals = locked(&self.approvals);
            approvals
                .get(&(bot.name().to_owned(), message.customer.id.clone()))
                .and_then(|queue| queue.iter().find(|pending| pending.token == token).cloned())
        };
        let pending = match remembered {
            Some(pending) => Some(pending),
            None => self.locate_pending(bot, token).await,
        };
        let Some(pending) = pending else {
            bot.say(&message.chat_id, ALREADY_ANSWERED, &[]).await;
            return;
        };
        if pending.question.form.is_some() {
            // The only choice of a form starts it. Anything else is not on the buttons.
            if number == 1 {
                self.start_form(bot, message, pending).await;
            } else {
                bot.say(&message.chat_id, &bot.config.messages.choose, &[]).await;
            }
            return;
        }
        match pending.question.answer(&number.to_string(), None) {
            Some(input) => self.resolve_approval(bot, &message.chat_id, pending, input).await,
            None => {
                bot.say(&message.chat_id, &bot.config.messages.choose, &[]).await;
            }
        }
    }

    /// The request of a paused run that `token` stands for, found in the store.
    async fn locate_pending(&self, bot: &Bot, token: &str) -> Option<Pending> {
        self.locate_in_store(bot, |candidate| candidate == token, 1).await.into_iter().next()
    }

    /// The requests of paused runs whose token satisfies `wanted`, found in the
    /// store, at most `most` of them.
    async fn locate_in_store(&self, bot: &Bot, wanted: impl Fn(&str) -> bool, most: usize) -> Vec<Pending> {
        let mut found = Vec::new();
        let Some(state) = self.state() else { return found };
        let mut cursor = None;
        for _ in 0..MAX_LOOKUP_PAGES {
            let filter = RunFilter {
                status: Some(RunStatus::Paused),
                limit: LOOKUP_PAGE,
                cursor: cursor.take(),
                ..RunFilter::default()
            };
            let Ok(page) = state.store().list(filter).await else { return found };
            for record in &page.runs {
                for request in requests_of(record) {
                    let token = reply::approval_token(bot.name(), &record.run_id, &request.key, record.epoch);
                    if !wanted(&token) {
                        continue;
                    }
                    let question = reply::question_of(&request, &bot.config.messages);
                    if !question.answerable {
                        continue;
                    }
                    let code = reply::short_code(&token);
                    found.push(Pending {
                        run_id: record.run_id.clone(),
                        key: request.key.clone(),
                        heading: format!("**Approval needed** ({}) (code {code})", record.workflow),
                        code,
                        token,
                        question,
                        request,
                    });
                    if found.len() >= most {
                        return found;
                    }
                }
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        found
    }

    /// How many requests wait in memory for `approver` of the channel named `channel`: the one
    /// they were shown and those queued behind it. A request is counted from the moment a typed
    /// answer can reach it, which is what a test has to wait for before it sends one.
    #[doc(hidden)]
    pub fn waiting_for(&self, channel: &str, approver: &str) -> usize {
        locked(&self.approvals).get(&(channel.to_owned(), approver.to_owned())).map_or(0, VecDeque::len)
    }

    /// The requests `approver` may answer that are in memory, oldest first.
    fn open_requests(&self, bot: &Bot, approver: &str) -> Vec<Pending> {
        let approvals = locked(&self.approvals);
        approvals
            .get(&(bot.name().to_owned(), approver.to_owned()))
            .map(|queue| queue.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// What a typed message of an approver is.
    ///
    /// A message answers one request only when it is clear which: the form the
    /// approver is filling in, the request whose code it starts with, or the one
    /// request that waits. When several wait, a message that could answer any of
    /// them answers none, and the approver is asked which one they mean.
    fn route_typed(&self, bot: &Bot, message: &InboundMessage) -> Typed {
        let text = message.text.trim();
        let approver = message.customer.id.as_str();
        let approval_only = bot.config.workflow.is_empty();
        if text.is_empty() {
            return Typed::Ignore;
        }
        if locked(&self.forms).contains_key(&(bot.name().to_owned(), approver.to_owned())) {
            return Typed::Session;
        }
        let open = self.open_requests(bot, approver);
        let nothing = if approval_only { Typed::Hint } else { Typed::Ignore };
        if let Some((code, rest)) = reply::parse_coded(text) {
            let mut named = open.iter().filter(|pending| pending.code == code);
            match (named.next(), named.next()) {
                (Some(_), Some(_)) => return Typed::Ambiguous,
                (Some(pending), None) => return Typed::Coded { pending: pending.clone(), rest: rest.to_owned() },
                // After a restart nothing is in memory: the store knows the request. Only a channel
                // that does nothing else can take the message to the store and back.
                (None, _) if approval_only => return Typed::Lookup { code, rest: rest.to_owned() },
                (None, _) => {}
            }
        }
        match open.as_slice() {
            [] => nothing,
            [pending] => {
                if reply_fits(pending, text, message.choice.as_deref()) {
                    Typed::Bare { pending: pending.clone() }
                } else {
                    nothing
                }
            }
            several => {
                if several.iter().any(|pending| reply_fits(pending, text, message.choice.as_deref())) {
                    Typed::Ambiguous
                } else {
                    nothing
                }
            }
        }
    }

    /// Carry out what [`Self::route_typed`] decided for a message of an approver.
    async fn carry_typed(&self, bot: &Arc<Bot>, message: &InboundMessage) {
        let chat = message.chat_id.as_str();
        match self.route_typed(bot, message) {
            Typed::Ignore => {}
            Typed::Session => self.continue_form(bot, message).await,
            Typed::Coded { pending, rest } => self.answer_named(bot, message, pending, &rest).await,
            Typed::Lookup { code, rest } => {
                let mut found = self.locate_in_store(bot, |token| reply::short_code(token) == code, 2).await;
                match (found.pop(), found.pop()) {
                    (Some(pending), None) => self.answer_named(bot, message, pending, &rest).await,
                    (Some(_), Some(_)) => {
                        bot.say(chat, "Two requests have that code. Tap the buttons of the question instead.", &[])
                            .await;
                    }
                    _ => {
                        bot.say(chat, ALREADY_ANSWERED, &[]).await;
                    }
                }
            }
            Typed::Bare { pending } => self.answer_named(bot, message, pending, message.text.trim()).await,
            Typed::Ambiguous => {
                let open = self.open_requests(bot, &message.customer.id);
                let lines: Vec<String> = open
                    .iter()
                    .map(|pending| {
                        let first =
                            pending.question.text.lines().find(|line| !line.trim().is_empty()).unwrap_or_default();
                        let first: String = first.chars().take(80).collect();
                        format!("- `{}` {first}", pending.code)
                    })
                    .collect();
                let text = format!(
                    "Several requests wait for you, so I did not answer any. Start your answer with the code of \
                     the one you mean, for example `{} 1`:\n{}",
                    open.first().map(|pending| pending.code.as_str()).unwrap_or("a3f2"),
                    lines.join("\n")
                );
                bot.say(chat, &text, &[]).await;
            }
            Typed::Hint => {
                let text = "Nothing waiting for you fits that. Tap a button of the question, or start your answer \
                            with the code of the request, for example `a3f2 1`.";
                bot.say(chat, text, &[]).await;
            }
        }
    }

    /// `reply` is meant for `pending`, the one the approver named or the only one that waits.
    async fn answer_named(&self, bot: &Arc<Bot>, message: &InboundMessage, pending: Pending, reply: &str) {
        let chat = message.chat_id.as_str();
        if pending.question.form.is_some() {
            let starts = reply.is_empty() || pending.question.answer(reply, message.choice.as_deref()).is_some();
            if starts {
                self.start_form(bot, message, pending).await;
            } else {
                bot.say(chat, &pending.question.text, &reply::bound_buttons(&pending.question.choices, &pending.token))
                    .await;
            }
            return;
        }
        if reply.is_empty() {
            // Only the code: show the question again.
            self.show_pending(bot, &message.customer.id, &pending).await;
            return;
        }
        match pending.question.answer(reply, message.choice.as_deref()) {
            Some(input) => self.resolve_approval(bot, chat, pending, input).await,
            None => {
                bot.say(chat, &bot.config.messages.choose, &[]).await;
            }
        }
    }

    /// The approver starts filling in the form of `pending`, in place of any form they had open.
    async fn start_form(&self, bot: &Arc<Bot>, message: &InboundMessage, pending: Pending) {
        let Some(form) = pending.question.form.clone() else { return };
        if timed_out(&pending) {
            bot.say(&message.chat_id, TIMED_OUT, &[]).await;
            return;
        }
        let run = form::FormRun::new(form);
        let first = run.first_question();
        let approver = message.customer.id.as_str();
        {
            let _gate = self.form_gate.lock().await;
            let session = FormSession { pending, run };
            self.keep_form(bot, approver, stored_form(&session)).await;
            locked(&self.forms).insert((bot.name().to_owned(), approver.to_owned()), session);
        }
        bot.say(&message.chat_id, &first, &[]).await;
    }

    /// A reply in the form the approver is filling in.
    async fn continue_form(&self, bot: &Arc<Bot>, message: &InboundMessage) {
        let approver = message.customer.id.as_str();
        let key = (bot.name().to_owned(), approver.to_owned());
        let chat = message.chat_id.as_str();
        let _gate = self.form_gate.lock().await;
        let (step, kept) = {
            let mut forms = locked(&self.forms);
            let Some(session) = forms.get_mut(&key) else { return };
            // The form lasts as long as its request: nothing typed after the time limit is taken.
            let step =
                if timed_out(&session.pending) { form::Step::TimedOut } else { session.run.reply(&message.text) };
            let pending = session.pending.clone();
            let kept = matches!(step, form::Step::Ask(_)).then(|| stored_form(session));
            if matches!(step, form::Step::Done(_) | form::Step::Cancelled | form::Step::TimedOut) {
                forms.remove(&key);
            }
            ((step, pending), kept)
        };
        match &kept {
            Some(stored) => self.keep_form(bot, approver, stored.clone()).await,
            None if !matches!(step.0, form::Step::Done(_)) => self.forget_form(bot, approver).await,
            // Done: the answer below takes the form with it.
            None => {}
        }
        match step {
            (form::Step::Ask(text), _) => {
                bot.say(chat, &text, &[]).await;
            }
            (form::Step::TimedOut, _) => {
                bot.say(chat, TIMED_OUT, &[]).await;
            }
            (form::Step::Cancelled, pending) => {
                let text = format!(
                    "Form stopped, nothing was sent. The request is still open (code {}): tap `{}` again, or answer \
                     it in the approvals inbox.",
                    pending.code,
                    reply::FILL_IN
                );
                bot.say(chat, &text, &[]).await;
            }
            (form::Step::Done(input), pending) => self.resolve_approval(bot, chat, pending, input).await,
        }
    }

    /// Drop the requests of `run_id` from every approver's list: the run is over, or was stopped
    /// while it waited ([`Self::run_stopped`]).
    ///
    /// An approver sees one question at a time. When the request they were shown goes this way
    /// (answered in the inbox, timed out, stopped), the one queued behind it is shown now: nobody
    /// else would, and a typed answer must never reach a request its approver has not seen.
    fn forget_approvals(self: &Arc<Self>, run_id: &str) {
        let next: Vec<(String, String, Pending)> = {
            let mut approvals = locked(&self.approvals);
            let mut next = Vec::new();
            for ((channel, approver), queue) in approvals.iter_mut() {
                let was_first = queue.front().is_some_and(|first| first.run_id == run_id);
                queue.retain(|pending| pending.run_id != run_id);
                if was_first && let Some(following) = queue.front() {
                    next.push((channel.clone(), approver.clone(), following.clone()));
                }
            }
            approvals.retain(|_, queue| !queue.is_empty());
            next
        };
        locked(&self.forms).retain(|_, session| session.pending.run_id != run_id);
        self.forget_kept(run_id, None);
        if next.is_empty() {
            return;
        }
        let channels = Arc::clone(self);
        let busy = crate::serve::hold::Busy::hold();
        graphrt_core::task::spawn(async move {
            let _busy = busy;
            for (channel, approver, following) in next {
                if let Some(bot) = channels.bot(&channel) {
                    channels.show_pending(bot, &approver, &following).await;
                }
            }
        });
    }

    /// A paused run was stopped without being resumed (its request timed out with no answer to
    /// give, or it was cancelled): no driver ends it, so [`Self::run_ended`] is never called for it.
    pub(crate) fn run_stopped(self: &Arc<Self>, run_id: &str) {
        self.forget_approvals(run_id);
    }

    /// Delete the forms the approvers left halfway for `run_id` (or only for the request `token` of it).
    /// The notes of which message asked it stay, see [`NOTE_RETENTION_MS`].
    fn forget_kept(&self, run_id: &str, token: Option<&str>) {
        let Some(keep) = self.keep() else { return };
        let channels: Vec<String> = self.bots.iter().map(|bot| bot.name().to_owned()).collect();
        let (run_id, token) = (run_id.to_owned(), token.map(str::to_owned));
        let busy = crate::serve::hold::Busy::hold();
        graphrt_core::task::spawn(async move {
            let _busy = busy;
            for channel in &channels {
                if let Err(error) = keep.drop_forms_of(channel, &run_id, token.as_deref()).await {
                    eprintln!("warning: channel `{channel}`: kept approval data could not be deleted: {error}");
                }
            }
        });
    }

    async fn resolve_approval(&self, bot: &Arc<Bot>, approver_chat: &str, pending: Pending, input: serde_json::Value) {
        let Some(state) = self.state() else { return };
        let inputs = serde_json::Map::from_iter([(pending.key.clone(), input)]);
        let answer = crate::serve::resume_detached(&state, &pending.run_id, inputs).await;
        // Everyone's copy of this request is done, whoever answered.
        let next: Vec<(String, Pending)> = {
            let mut approvals = locked(&self.approvals);
            let mut next = Vec::new();
            for ((channel, approver), queue) in approvals.iter_mut() {
                let was_first = queue.front().is_some_and(|first| first.run_id == pending.run_id);
                queue.retain(|other| other.run_id != pending.run_id || other.key != pending.key);
                if channel == bot.name()
                    && was_first
                    && let Some(following) = queue.front()
                {
                    next.push((approver.clone(), following.clone()));
                }
            }
            approvals.retain(|_, queue| !queue.is_empty());
            next
        };
        locked(&self.forms).retain(|_, session| session.pending.run_id != pending.run_id);
        self.forget_kept(&pending.run_id, Some(&pending.token));
        let said = if answer.status().is_success() { "Done. The run continues." } else { ALREADY_ANSWERED };
        bot.say(approver_chat, said, &[]).await;
        for (approver, following) in next {
            self.show_pending(bot, &approver, &following).await;
        }
    }

    /// A message of a person of the team to the customer of `chat_id`, kept in
    /// the conversation as an answer.
    ///
    /// @throws String - Why it was not sent.
    pub(crate) async fn operator_message(&self, bot: &Arc<Bot>, chat_id: &str, text: &str) -> Result<(), String> {
        let state = self.state().ok_or("the server is stopping")?;
        let conversation_id = conversation_id(bot.name(), chat_id);
        let conversation = match state.conversations() {
            Some(conversations) => conversations.store().get(&conversation_id).await.ok().flatten(),
            None => None,
        };
        let Some(link) = conversation.and_then(|conversation| conversation.channel) else {
            return Err("this customer has not written yet: a channel only answers who wrote first".to_owned());
        };
        #[cfg(feature = "channel-whatsapp")]
        if bot.whatsapp.is_some() && !graphrt_channel::whatsapp::service_window_open(link.last_inbound_ms, now_ms()) {
            return Err(ChannelError::OutsideServiceWindow.to_string());
        }
        bot.channel.send_text(&link.chat_id, text, &[]).await.map_err(|error| error.to_string())?;
        if let Some(conversations) = state.conversations() {
            let text = text.to_owned();
            let stored = conversations
                .change(&conversation_id, move |conversation, limits| {
                    conversation.add_message(Role::Assistant, &text, now_ms(), limits);
                })
                .await;
            if let Err(error) = stored {
                eprintln!("warning: channel `{}`: cannot keep a message: {error}", bot.name());
            }
        }
        Ok(())
    }

    /// Hand the customer of `chat_id` to a person of the team (`human`), or back
    /// to the workflow.
    ///
    /// @throws String - When the customer has no conversation.
    pub(crate) async fn set_human(&self, bot: &Bot, chat_id: &str, human: bool) -> Result<(), String> {
        let state = self.state().ok_or("the server is stopping")?;
        let conversations = state.conversations().ok_or("the server keeps no conversations")?;
        let changed = conversations
            .change(&conversation_id(bot.name(), chat_id), move |conversation, _| {
                if let Some(link) = &mut conversation.channel {
                    link.human = human;
                }
            })
            .await
            .map_err(|error| error.to_string())?;
        changed.map(|_| ()).ok_or_else(|| "this customer has not written yet".to_owned())
    }
}

/// What became of a message that arrived while a run waits.
enum Waiting {
    /// It answered the question: the run continues.
    Resumed,
    /// The customer was told something, and the run still waits.
    Told,
    /// The run no longer waits: the message is an ordinary one.
    Gone,
}

#[cfg_attr(not(feature = "files"), allow(dead_code))]
fn now_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default()
}

/// A workspace file name for what a customer sent: their name without anything
/// but letters, digits, `.`, `-` and `_`, else `file` with the type's extension.
#[cfg_attr(not(feature = "files"), allow(dead_code))]
fn inbox_file_name(name: Option<&str>, mime_type: Option<&str>) -> String {
    let extension = match mime_type.unwrap_or_default() {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "application/pdf" => "pdf",
        "audio/ogg" => "ogg",
        "audio/mpeg" => "mp3",
        "video/mp4" => "mp4",
        "text/plain" => "txt",
        _ => "bin",
    };
    let last = name.unwrap_or_default().rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = last
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .take(80)
        .collect();
    let cleaned = cleaned.trim_start_matches('.');
    if cleaned.is_empty() {
        format!("file.{extension}")
    } else if cleaned.contains('.') {
        cleaned.to_owned()
    } else {
        format!("{cleaned}.{extension}")
    }
}

/// File values in `value`, at most three levels down.
fn collect_files(value: &Value, depth: usize, files: &mut Vec<graphrt_core::value::File>) {
    match value {
        Value::File(file) => {
            if !files.iter().any(|known| known.reference == file.reference && known.url == file.url) {
                files.push((**file).clone());
            }
        }
        Value::Array(items) if depth < 3 => items.iter().for_each(|item| collect_files(item, depth + 1, files)),
        Value::Object(fields) if depth < 3 => fields.values().for_each(|field| collect_files(field, depth + 1, files)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_stable_and_safe_as_file_names() {
        assert_eq!(conversation_id("telegram", "42"), "ch-telegram-42");
        assert_eq!(conversation_id("telegram", "-100123"), "ch-telegram--100123");
        assert_eq!(conversation_id("wa", "../../x y"), "ch-wa-______x_y");
        assert_eq!(conversation_id("slack", "C1:1700000000.000100"), "ch-slack-C1_1700000000_000100");
        let long = |n: u32| format!("a:1{}{n}", "x".repeat(90));
        let (first, second) = (conversation_id("teams", &long(1)), conversation_id("teams", &long(2)));
        assert_ne!(first, second, "long ids that share a start are two conversations");
        assert!(first.len() < 100 && first.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
        assert!(is_channel_conversation("ch-telegram-42"));
        assert!(!is_channel_conversation("conv-1a-1"));
        let id = run_id("telegram", "42:5");
        assert_eq!(id, run_id("telegram", "42:5"), "a redelivery has the same run id");
        assert_ne!(id, run_id("telegram", "42:6"));
        assert!(id.starts_with("chn-telegram-") && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    }

    #[test]
    fn inbox_names_keep_no_path_and_always_have_an_extension() {
        assert_eq!(inbox_file_name(Some("../../etc/passwd"), None), "passwd.bin");
        assert_eq!(inbox_file_name(Some("Faktur Juli.pdf"), Some("application/pdf")), "Faktur_Juli.pdf");
        assert_eq!(inbox_file_name(None, Some("image/jpeg")), "file.jpg");
        assert_eq!(inbox_file_name(Some("..."), Some("image/png")), "file.png");
    }
}
