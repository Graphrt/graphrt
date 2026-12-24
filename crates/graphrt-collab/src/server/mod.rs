//! The collaboration server (cargo feature `server`).
//!
//! One binary serves both ways Graphrt runs it:
//!
//! - **hosted** ([`Mode::Hosted`]): Graphrt's service, many teams on one
//!   server, open sign up through the identity provider, quotas per account;
//! - **self hosted** ([`Mode::SelfHosted`]): one company on its own server,
//!   sign in limited by the console's role rules (`auth.roles`).
//!
//! What it does: accounts and sign in ([`accounts`], OpenID Connect through
//! the console's provider code, or invite codes), team workspaces with the
//! console's roles ([`workspaces`]), live rooms that merge edits and show who
//! is there ([`room`], [`sync`]), versions, an audit log and secrets per
//! workspace (the console's), and plugin services ([`services`]).

pub mod accounts;
pub mod admin;
pub mod closures;
pub mod config;
mod error;
pub mod http;
pub mod rate;
pub mod room;
#[cfg(feature = "services")]
pub mod services;
mod sync;
pub mod tls;
pub mod token;
mod util;
pub mod workspaces;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use graphrt_console::audit::{Actor, AuditLog, Event};
use graphrt_console::oidc::{Provider, VerifierSource};

use self::accounts::Accounts;
use self::config::PublicUrl;
pub use self::config::{CollabConfig, Mode};
pub use self::error::{ServerError, ServerResult};
use self::rate::{Limiter, Rule};
use self::room::{RoomLimits, Rooms};
use self::token::{AccessClaims, SigningKey};
pub use self::util::DATA_FORMAT;
use self::util::{MS_PER_MINUTE, now_ms};
use self::workspaces::Workspaces;

/// Sign ins waiting for the identity provider, at most.
const MAX_PENDING_LOGINS: usize = 10_000;
/// How long a sign in may take at the provider.
const LOGIN_TTL_MS: u64 = 10 * MS_PER_MINUTE;
/// How long the one time code of a finished sign in lasts.
const CODE_TTL_MS: u64 = 60 * 1000;

/// What [`Server::open`] needs besides the config.
#[derive(Debug)]
pub struct Options {
    pub config: CollabConfig,
    /// The token signing key text, when one is configured (else a generated one in `data_dir`).
    pub signing_key: Option<String>,
    /// The key text of workspace secrets, when one is configured.
    pub secrets_key: Option<String>,
    /// The client ids of providers configured with `client_id_env`, by provider id.
    /// A provider without one is off.
    pub client_ids: BTreeMap<String, String>,
    /// The client secrets of providers configured with `client_secret_env`, by provider id.
    pub client_secrets: BTreeMap<String, String>,
    /// Checks the signatures of ID tokens (needed with an identity provider).
    pub verifiers: Option<Arc<dyn VerifierSource>>,
}

/// Keys of the services the server talks to or is called by, read from the environment by the
/// caller (never from the config file). Start from `ServiceKeys::default()` and set what the
/// config asks for.
#[derive(Clone, Default)]
#[non_exhaustive]
pub struct ServiceKeys {
    /// The key of each admin client (`admin.clients`), by client id.
    pub admin: BTreeMap<String, String>,
    /// Billing's service token for closures, needed when `billing.url` is set.
    pub billing_token: Option<String>,
}

impl std::fmt::Debug for ServiceKeys {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the keys.
        formatter
            .debug_struct("ServiceKeys")
            .field("admin", &self.admin.keys().collect::<Vec<_>>())
            .field("billing_token", &self.billing_token.as_ref().map(|_| ".."))
            .finish()
    }
}

/// An identity provider people sign in with.
#[derive(Debug)]
pub(crate) struct SignInProvider {
    pub id: String,
    pub name: String,
    /// The issuer as configured: accounts are `<issuer> <sub>`.
    pub issuer: String,
    pub groups_claim: String,
    pub email_verified_claim: Option<String>,
    pub provider: Provider,
}

/// A sign in waiting for the identity provider.
#[derive(Debug)]
pub(crate) struct PendingLogin {
    /// The index of the provider in [`Server::providers`].
    pub provider: usize,
    pub nonce: String,
    pub verifier: String,
    /// The app's loopback address, its state and its PKCE challenge.
    pub redirect_uri: String,
    pub client_state: String,
    pub client_challenge: String,
    pub device: String,
    /// The web client of `redirect_uri` (`auth.web_clients`), `None` for a loopback app.
    pub web_client: Option<String>,
    pub expires_ms: u64,
}

/// A finished sign in the app trades for tokens.
#[derive(Debug)]
pub(crate) struct AuthCode {
    pub account: String,
    pub redirect_uri: String,
    pub challenge: String,
    pub device: String,
    /// The web client that must authenticate to trade the code.
    pub web_client: Option<String>,
    pub expires_ms: u64,
}

/// The collaboration server.
#[derive(Debug)]
pub struct Server {
    pub(crate) config: CollabConfig,
    pub(crate) public: PublicUrl,
    pub(crate) accounts: Accounts,
    pub(crate) workspaces: Workspaces,
    pub(crate) rooms: Arc<Rooms>,
    pub(crate) signing: SigningKey,
    pub(crate) audit: AuditLog,
    pub(crate) providers: Vec<SignInProvider>,
    /// Configured providers that are off (no client id yet), with why.
    pub(crate) providers_off: Vec<String>,
    pub(crate) logins: Mutex<HashMap<String, PendingLogin>>,
    pub(crate) codes: Mutex<HashMap<String, AuthCode>>,
    pub(crate) requests: Limiter,
    pub(crate) sign_in_attempts: Limiter,
    /// Workspace deletes per account and day (each leaves a closure for billing).
    pub(crate) workspace_deletes: Limiter,
    pub(crate) sessions: Mutex<HashMap<String, usize>>,
    /// The clients of the operator's admin API. Empty: that API does not exist here.
    pub(crate) admin_clients: Vec<admin::AdminClient>,
    /// Closures waiting for billing, and those it answered.
    pub(crate) closures: closures::Closures,
    /// One operator change of an account or owner at a time (an enable cannot run in the
    /// middle of a delete). Released before billing is waited for.
    pub(crate) admin_changes: tokio::sync::Mutex<()>,
    #[cfg(feature = "services")]
    pub(crate) services: services::Services,
}

impl Server {
    /// Open the server's files and check its config.
    ///
    /// @throws ServerError - On an unusable config or key, or files that cannot be read.
    pub fn open(options: Options) -> ServerResult<Arc<Self>> {
        Self::open_with_admin_keys(options, &BTreeMap::new())
    }

    /// [`Server::open`] for a config that lists admin clients (`admin.clients`, preview):
    /// `admin_keys` holds the key of each, by client id, read from the variable its `key_env`
    /// names. A listed client without its key stops the server from starting, so the admin API
    /// is never half configured; with [`Server::open`] such a config does not start at all.
    ///
    /// @throws ServerError - As [`Server::open`], and when a listed client has no usable key.
    pub fn open_with_admin_keys(options: Options, admin_keys: &BTreeMap<String, String>) -> ServerResult<Arc<Self>> {
        if options.config.billing.url().is_some() {
            return Err(ServerError::Config(
                "billing.url is set, and this way of opening the server passes no billing token: use Server::open_with_keys"
                    .into(),
            ));
        }
        let keys = ServiceKeys { admin: admin_keys.clone(), billing_token: None };
        Self::open_with_keys(options, &keys)
    }

    /// [`Server::open`] with the keys of the admin clients (`admin.clients`) and billing's
    /// token (`billing`). A listed admin client without its key, or `billing.url` without a
    /// token, stops the server from starting.
    ///
    /// @throws ServerError - As [`Server::open`], and when a key the config asks for is missing.
    pub fn open_with_keys(options: Options, keys: &ServiceKeys) -> ServerResult<Arc<Self>> {
        let admin_keys = &keys.admin;
        let Options { config, signing_key, secrets_key, client_ids, mut client_secrets, verifiers } = options;
        config.check()?;
        let public = config.public()?;
        util::ensure_dir(&config.data_dir)?;
        util::check_data_format(&config.data_dir)?;
        let signing = match signing_key.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
            Some(text) => SigningKey::parse(text)?,
            None => SigningKey::load_or_create(&config.data_dir)?,
        };
        let mut providers = Vec::new();
        let mut providers_off = Vec::new();
        for wanted in config.auth.all_providers() {
            let client_id = wanted.client_id.clone().or_else(|| client_ids.get(&wanted.id).cloned());
            let Some(client_id) = client_id.map(|c| c.trim().to_owned()).filter(|c| !c.is_empty()) else {
                let variable = wanted.client_id_env.as_deref().unwrap_or_default();
                providers_off.push(format!("{} is off until ${variable} is set", wanted.id));
                continue;
            };
            let client_secret = client_secrets.remove(&wanted.id);
            if let Some(variable) = &wanted.client_secret_env
                && client_secret.is_none()
            {
                return Err(ServerError::Config(format!(
                    "auth.providers.{}: the client secret variable ${variable} is not set",
                    wanted.id
                )));
            }
            let verifiers = verifiers.clone().ok_or_else(|| {
                ServerError::Config(
                    "an identity provider needs an ID token verifier (built with the CLI's `jwt`)".into(),
                )
            })?;
            let provider =
                Provider::new(wanted.oidc(client_id), client_secret, public.join("/v1/auth/callback"), verifiers)?;
            providers.push(SignInProvider {
                name: wanted.display_name(),
                id: wanted.id,
                issuer: wanted.issuer,
                groups_claim: wanted.groups_claim,
                email_verified_claim: wanted.email_verified_claim,
                provider,
            });
        }
        // The admin API fails closed: a listed client whose key is missing or short stops the
        // start, so a typo in a variable name never leaves the API open or half configured.
        let mut admin_clients = Vec::new();
        for client in &config.admin.clients {
            let key =
                admin_keys.get(&client.id).map(|key| key.trim()).filter(|key| !key.is_empty()).ok_or_else(|| {
                    ServerError::Config(format!(
                        "admin.clients.{}: the key variable ${} is not set",
                        client.id, client.key_env
                    ))
                })?;
            admin_clients.push(admin::AdminClient::new(&client.id, key, client.access)?);
        }
        // Billing fails closed the same way: an address without its token stops the start.
        let billing = match config.billing.url() {
            Some(url) => {
                let token = keys.billing_token.as_deref().map(str::trim).filter(|token| !token.is_empty()).ok_or_else(
                    || {
                        ServerError::Config(format!(
                            "billing: the token variable ${} is not set (billing.url is)",
                            config.billing.token_env
                        ))
                    },
                )?;
                Some(closures::BillingClient::new(url, token, config.billing.timeout_seconds)?)
            }
            None => None,
        };
        let limits = &config.limits;
        let rooms = Arc::new(Rooms::new(RoomLimits {
            max_doc_bytes: limits.max_doc_bytes,
            auto_versions: limits.auto_versions,
            version_every_ms: limits.version_every_minutes.max(1) * MS_PER_MINUTE,
        }));
        #[cfg(feature = "services")]
        let services = services::Services::load(&config.plugins)?;
        let server = Arc::new(Self {
            accounts: Accounts::open(&config.data_dir, config.auth.refresh_token_days)?,
            workspaces: Workspaces::open(&config.data_dir, config.audit.retention_days, secrets_key)?,
            audit: AuditLog::open(&config.data_dir, config.audit.retention_days)?,
            requests: Limiter::new(Rule::per_minute(limits.requests_per_minute)),
            sign_in_attempts: Limiter::new(Rule::per_minute(30)),
            workspace_deletes: Limiter::new(Rule {
                capacity: f64::from(http::WORKSPACE_DELETES_PER_DAY),
                per_second: f64::from(http::WORKSPACE_DELETES_PER_DAY) / 86_400.0,
            }),
            rooms,
            signing,
            providers,
            providers_off,
            logins: Mutex::new(HashMap::new()),
            codes: Mutex::new(HashMap::new()),
            sessions: Mutex::new(HashMap::new()),
            admin_clients,
            closures: closures::Closures::open(&config.data_dir, billing)?,
            admin_changes: tokio::sync::Mutex::new(()),
            #[cfg(feature = "services")]
            services,
            public,
            config,
        });
        #[cfg(feature = "services")]
        server.services.attach(&server);
        Ok(server)
    }

    /// The config.
    pub fn config(&self) -> &CollabConfig {
        &self.config
    }

    /// One line for the startup banner.
    pub fn describe(&self) -> String {
        let names: Vec<&str> = self.providers.iter().map(|p| p.name.as_str()).collect();
        let mut sign_in = match (names.is_empty(), self.config.auth.invite_accounts()) {
            (false, true) => format!("sign in with {} or invite codes", names.join(", ")),
            (false, false) => format!("sign in with {}", names.join(", ")),
            (true, true) => "invite codes".to_owned(),
            (true, false) => "no way to sign in yet".to_owned(),
        };
        if !self.providers_off.is_empty() {
            sign_in.push_str(&format!(", {}", self.providers_off.join(", ")));
        }
        let mode = match self.config.mode {
            Mode::Hosted => "hosted",
            Mode::SelfHosted => "self hosted",
        };
        format!(
            "collaboration server at {} ({mode}, {sign_in}, {} workspaces, {} accounts)",
            self.public.join(""),
            self.workspaces.of_all(),
            self.accounts.len()
        )
    }

    /// Write `event` to the server's audit log (sign ins, workspaces made and deleted).
    pub(crate) fn record(&self, event: Event) {
        if let Err(error) = self.audit.append(event) {
            eprintln!("{}", util::audit_write_failed_line("server", &error));
        }
    }

    /// A signed access token for `account`, scoped to `workspace` when given.
    pub(crate) fn access_token(&self, account: &str, workspace: Option<&str>) -> ServerResult<(String, u64)> {
        let now = now_ms() / 1000;
        let ttl = self.config.auth.access_token_minutes * 60;
        let claims =
            AccessClaims { sub: account.to_owned(), ws: workspace.map(str::to_owned), iat: now, exp: now + ttl };
        Ok((self.signing.sign(&claims)?, ttl))
    }

    /// Bootstrap without the HTTP API (the `graphrt collab invite` command):
    /// create workspace `name` when there is none of that name, and an invite to it.
    ///
    /// @returns The workspace id and the invite code.
    /// @throws ServerError - When the files cannot be written.
    pub fn bootstrap_invite(
        &self,
        name: &str,
        role: graphrt_console::Role,
        email: Option<String>,
        expires_hours: u64,
    ) -> ServerResult<(String, String)> {
        let existing = self.workspaces.by_name(name);
        let workspace = match existing {
            Some(id) => id,
            None => {
                // Owned by nobody until the invite is redeemed: the first owner joins with it.
                let workspace = self.workspaces.create_unowned(name)?;
                self.record(Event::ok(Actor::system(), "workspace.create").target(workspace.clone()));
                workspace
            }
        };
        let (invite, code) = self.workspaces.invite(&workspace, role, email, 1, expires_hours, "system")?;
        if let Ok(files) = self.workspaces.files(&workspace) {
            files.record(
                Event::ok(Actor::system(), "invite.create")
                    .target(invite.id)
                    .details(serde_json::json!({ "role": role })),
            );
        }
        Ok((workspace, code))
    }

    /// The link that carries an invite code (`<public url>/join#<code>`).
    pub fn invite_link(&self, code: &str) -> String {
        format!("{}#{code}", self.public.join("/join"))
    }

    /// Save every open project and workspace (at shutdown).
    pub fn shutdown(&self) {
        self.rooms.checkpoint_all();
        self.workspaces.flush();
    }

    /// The web client that registered `redirect_uri` (exact match).
    pub(crate) fn web_client_of(&self, redirect_uri: &str) -> Option<&config::WebClientConfig> {
        self.config.auth.web_clients.iter().find(|client| client.redirect_uris.iter().any(|uri| uri == redirect_uri))
    }

    /// Whether the invite page may send people back to `url`: exactly one of
    /// the `return_urls` of a web client.
    pub(crate) fn is_return_url(&self, url: &str) -> bool {
        self.config.auth.web_clients.iter().any(|client| client.return_urls.iter().any(|known| known == url))
    }

    /// The invite page of this server (`<public_url>/join`), which signs in
    /// in the browser like an app on a loopback address (PKCE, no secret).
    pub(crate) fn join_page_url(&self) -> String {
        self.public.join("/join")
    }

    /// Whether `id` and `secret` are the credentials of the web client `expected`.
    pub(crate) fn web_client_authenticates(&self, expected: &str, id: Option<&str>, secret: Option<&str>) -> bool {
        let (Some(id), Some(secret)) = (id, secret) else { return false };
        let Some(client) = self.config.auth.web_clients.iter().find(|client| client.id == expected) else {
            return false;
        };
        let hash = util::sha256_hex(secret.as_bytes());
        // Both checks run, so the time does not tell which one failed.
        let id_ok = util::constant_time_eq(id.as_bytes(), expected.as_bytes());
        let secret_ok =
            util::constant_time_eq(hash.as_bytes(), client.secret_sha256.trim().to_ascii_lowercase().as_bytes());
        id_ok & secret_ok
    }

    /// Forget expired sign ins and codes.
    pub(crate) fn prune_logins(&self) {
        let now = now_ms();
        self.logins.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|_, l| l.expires_ms > now);
        self.codes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|_, c| c.expires_ms > now);
    }

    pub(crate) fn add_login(&self, state: String, mut login: PendingLogin) -> ServerResult<()> {
        self.prune_logins();
        let mut logins = self.logins.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if logins.len() >= MAX_PENDING_LOGINS {
            return Err(ServerError::TooMany("too many sign ins in progress, try again in a minute".into()));
        }
        login.expires_ms = now_ms() + LOGIN_TTL_MS;
        logins.insert(state, login);
        Ok(())
    }

    pub(crate) fn add_code(&self, code_hash: String, mut code: AuthCode) {
        code.expires_ms = now_ms() + CODE_TTL_MS;
        self.codes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(code_hash, code);
    }
}
