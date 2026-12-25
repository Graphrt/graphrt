//! `graphrt collab` (feature `collab`): the collaboration server.
//!
//! - `graphrt collab serve --config collab.yaml`: serve it (hosted or self hosted, per the config).
//! - `graphrt collab invite --config collab.yaml --workspace "Acme"`: the first
//!   owner invite of a new server (works without the server running).
//! - `graphrt collab check --config collab.yaml`: check a config and print a summary.
//! - `graphrt collab key`: a new random key for `GRAPHRT_COLLAB_SIGNING_KEY` or the secrets key.
//! - `graphrt collab cleanup --config collab.yaml --dry-run`: list (then remove, without
//!   `--dry-run`) the folders of deleted workspaces that a server up to 2.2.0 wrote again.
//! - `graphrt collab admin disable acct_... --confirm ana@example.com --reason "..."`: the
//!   operator's admin API of a running server (signed requests, see docs/collab.md): show,
//!   disable, enable and delete accounts, and the closures waiting for billing.
//!
//! See docs/collab.md.

use std::path::PathBuf;
use std::sync::Arc;

use clap::{Args, Subcommand, ValueEnum};
use graphrt_collab::server::{CollabConfig, Options, Server};

use crate::error::CliError;

/// The variable that names the config when `--config` is not given.
const CONFIG_ENV: &str = "GRAPHRT_COLLAB_CONFIG";

/// Options of `graphrt collab`.
#[derive(Debug, Args)]
pub struct CollabArgs {
    #[command(subcommand)]
    pub command: CollabCommand,
}

/// A role in a workspace.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum RoleArg {
    Owner,
    /// Can edit.
    Operator,
    Viewer,
}

/// Subcommands of `graphrt collab`.
#[derive(Debug, Subcommand)]
pub enum CollabCommand {
    /// Serve the collaboration server.
    Serve {
        /// The config file (YAML); default `$GRAPHRT_COLLAB_CONFIG`.
        #[arg(long, value_name = "FILE")]
        config: Option<PathBuf>,
        /// Listen address (overrides the config).
        #[arg(long, value_name = "HOST:PORT")]
        listen: Option<std::net::SocketAddr>,
    },
    /// Make an invite to a workspace (created when there is none of that name):
    /// how the first owner of a new server gets in.
    Invite {
        #[arg(long, value_name = "FILE")]
        config: Option<PathBuf>,
        /// The workspace name.
        #[arg(long)]
        workspace: String,
        #[arg(long, value_enum, default_value = "owner")]
        role: RoleArg,
        /// Only this verified email may use it (with an identity provider).
        #[arg(long)]
        email: Option<String>,
        /// Hours the invite lasts.
        #[arg(long, default_value_t = 72)]
        hours: u64,
    },
    /// Check a config and print a summary.
    Check {
        #[arg(long, value_name = "FILE")]
        config: Option<PathBuf>,
    },
    /// Print a new random 32 byte key (hex).
    Key,
    /// Remove the folders of deleted workspaces that a server up to 2.2.0 wrote again (a project
    /// that was open while its workspace was deleted): folders `workspaces/ws_...` of `data_dir`
    /// with no `workspace.json` and nothing changed for a day. Nothing else is touched.
    Cleanup {
        #[arg(long, value_name = "FILE")]
        config: Option<PathBuf>,
        /// Only list what would be removed.
        #[arg(long)]
        dry_run: bool,
    },
    /// The operator's admin API of a running server (preview): accounts and closures. The key
    /// comes from $GRAPHRT_COLLAB_ADMIN_KEY only.
    Admin(AdminArgs),
}

/// Where the admin API is and who signs.
#[derive(Debug, Args)]
pub struct AdminArgs {
    /// The server's public URL; default `$GRAPHRT_COLLAB_ADMIN_URL`.
    #[arg(long, value_name = "URL")]
    pub server: Option<String>,
    /// The admin client id (`admin.clients`); default `$GRAPHRT_COLLAB_ADMIN_CLIENT`.
    #[arg(long, value_name = "ID")]
    pub client: Option<String>,
    /// Your email, written to the audit log and sent to billing; default `$GRAPHRT_COLLAB_ADMIN_ACTOR`.
    #[arg(long, value_name = "EMAIL")]
    pub actor: Option<String>,
    #[command(subcommand)]
    pub command: AdminCommand,
}

/// What to ask the admin API.
#[derive(Debug, Subcommand)]
pub enum AdminCommand {
    /// Show an account: its workspaces, sign ins and closures.
    Account { account: String },
    /// A page of accounts in id order (id, email, name, disabled, ...).
    Accounts {
        /// The id after which the page starts (`next_cursor` of the page before).
        #[arg(long)]
        cursor: Option<String>,
        /// 1 to 200.
        #[arg(long, default_value_t = 200)]
        limit: usize,
    },
    /// Disable an account: every sign in and open session ends at once, billing is told.
    Disable(AccountChange),
    /// Enable a disabled account again (billing is not reopened by this).
    Enable(AccountChange),
    /// Delete an account, its sign ins, memberships and invites; billing is told.
    Delete(AccountChange),
    /// Closures sent to billing, or waiting for it.
    Closures {
        /// `pending`, `done`, `failed`, `cancelled` or `superseded`.
        #[arg(long)]
        state: Option<String>,
    },
    /// Close an owner at billing from this server: a team the person alone owns (disable keeps
    /// the workspace), or an account or team this server no longer has (delete).
    Close {
        /// `account` or `team`.
        #[arg(long)]
        kind: String,
        /// `acct_...` or `ws_...`.
        #[arg(long)]
        owner: String,
        /// `disable` or `delete`.
        #[arg(long)]
        action: String,
        /// The workspace's or account's name while it exists here, else the id again.
        #[arg(long)]
        confirm: Option<String>,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Send waiting closures now (one with --id, also a failed one).
    Retry {
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        reason: String,
    },
}

/// An account and the checks of a change to it.
#[derive(Debug, Args)]
pub struct AccountChange {
    /// The account id (`acct_...`).
    pub account: String,
    /// The account's email or name: it must match, so a mistyped id changes nobody.
    #[arg(long)]
    pub confirm: Option<String>,
    /// Why: written to the audit log and sent to billing.
    #[arg(long)]
    pub reason: Option<String>,
    /// Only show what would happen.
    #[arg(long)]
    pub dry_run: bool,
    /// Disable an account made by an invite although it cannot sign in again after an enable.
    #[arg(long = "final")]
    pub final_for_invite_account: bool,
}

fn config_path(config: Option<PathBuf>) -> Result<PathBuf, CliError> {
    config
        .or_else(|| std::env::var_os(CONFIG_ENV).filter(|v| !v.is_empty()).map(PathBuf::from))
        .ok_or_else(|| CliError::usage(format!("give --config FILE or set ${CONFIG_ENV}")))
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

/// Open the server of the config at `path`, keys from the environment.
fn open(path: &std::path::Path, listen: Option<std::net::SocketAddr>) -> Result<Arc<Server>, CliError> {
    let usage = |error: graphrt_collab::server::ServerError| CliError::usage(format!("collab: {error}"));
    let mut config = CollabConfig::load(path).map_err(usage)?;
    if let Some(listen) = listen {
        config.listen = listen;
    }
    let secrets_key = match env_value(&config.secrets.key_env) {
        Some(key) => Some(key),
        None => match &config.secrets.key_file {
            Some(file) => Some(std::fs::read_to_string(file).map_err(|error| {
                CliError::usage(format!("collab: cannot read the secrets key file {}: {error}", file.display()))
            })?),
            None => None,
        },
    };
    // A provider whose client id variable is empty is off; one with a client id
    // needs the secret its config names.
    let mut client_ids = std::collections::BTreeMap::new();
    let mut client_secrets = std::collections::BTreeMap::new();
    for provider in config.auth.all_providers() {
        let client_id = match &provider.client_id_env {
            Some(name) => env_value(name),
            None => provider.client_id.clone(),
        };
        let Some(client_id) = client_id else { continue };
        if let Some(name) = &provider.client_secret_env {
            let secret = env_value(name).ok_or_else(|| {
                CliError::usage(format!("collab: the client secret variable ${name} of `{}` is not set", provider.id))
            })?;
            client_secrets.insert(provider.id.clone(), secret);
        }
        client_ids.insert(provider.id, client_id);
    }
    let signing_key = env_value(&config.auth.signing_key_env);
    // Billing's token for closures, read only when the config turns billing on. Without it such
    // a config does not start (`Server::open_with_keys` names the variable).
    let billing_token = config.billing.url().and_then(|_| env_value(&config.billing.token_env));
    // The keys of the admin clients (preview). A listed client without its key is refused by
    // `Server::open`, so the admin API is never half configured.
    let admin_keys: std::collections::BTreeMap<String, String> = config
        .admin
        .clients
        .iter()
        .filter_map(|client| env_value(&client.key_env).map(|key| (client.id.clone(), key)))
        .collect();
    let options = Options {
        config,
        signing_key,
        secrets_key,
        client_ids,
        client_secrets,
        verifiers: Some(Arc::new(crate::serve::console::JwksVerifiers)),
    };
    let mut keys = graphrt_collab::server::ServiceKeys::default();
    keys.admin = admin_keys;
    keys.billing_token = billing_token;
    Server::open_with_keys(options, &keys).map_err(usage)
}

/// Run `graphrt collab`.
///
/// @returns The exit code.
/// @throws CliError - On a bad config, a port in use, or a failed server.
pub fn collab(args: CollabArgs) -> Result<u8, CliError> {
    match args.command {
        CollabCommand::Key => {
            use ring::rand::SecureRandom as _;
            let mut key = [0u8; 32];
            ring::rand::SystemRandom::new().fill(&mut key).map_err(|_| CliError::failed("no system randomness"))?;
            print_line(&crate::hex::to_hex(&key))?;
            Ok(0)
        }
        CollabCommand::Admin(admin) => admin_command(admin),
        CollabCommand::Cleanup { config, dry_run } => cleanup(&config_path(config)?, dry_run),
        CollabCommand::Check { config } => {
            let server = open(&config_path(config)?, None)?;
            print_line(&server.describe())?;
            Ok(0)
        }
        CollabCommand::Invite { config, workspace, role, email, hours } => {
            let server = open(&config_path(config)?, None)?;
            let role = match role {
                RoleArg::Owner => graphrt_console::Role::Owner,
                RoleArg::Operator => graphrt_console::Role::Operator,
                RoleArg::Viewer => graphrt_console::Role::Viewer,
            };
            let (workspace_id, code) = server
                .bootstrap_invite(&workspace, role, email, hours)
                .map_err(|error| CliError::failed(format!("collab: {error}")))?;
            print_line(&format!("workspace: {workspace} ({workspace_id})"))?;
            print_line(&format!("role:      {}", role.name()))?;
            print_line(&format!("link:      {}", server.invite_link(&code)))?;
            print_line(&format!("code:      {code}"))?;
            eprintln!("Open Graphrt Desktop, choose Share > Join a team and paste the link. It works once.");
            Ok(0)
        }
        CollabCommand::Serve { config, listen } => {
            let server = open(&config_path(config)?, listen)?;
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(|e| CliError::failed(format!("cannot start runtime: {e}")))?;
            eprintln!("graphrt {}: {}", env!("CARGO_PKG_VERSION"), server.describe());
            eprintln!(
                "  listening on {}{}",
                server.config().listen,
                if server.config().tls.is_some() { " (TLS)" } else { "" }
            );
            let result = runtime.block_on(graphrt_collab::server::http::serve(server, shutdown_signal()));
            runtime.shutdown_timeout(std::time::Duration::from_secs(2));
            result.map(|()| 0).map_err(|error| CliError::failed(format!("collab: {error}")))
        }
    }
}

/// `graphrt collab cleanup`: list, and unless `dry_run` remove, the leftover folders of deleted
/// workspaces.
///
/// @returns 0, or 1 when a folder could not be removed.
/// @throws CliError - On a bad config or an unreadable data directory.
fn cleanup(config: &std::path::Path, dry_run: bool) -> Result<u8, CliError> {
    use graphrt_collab::server::workspaces::{LEFTOVER_MIN_AGE, leftover_folders, remove_leftover_folder};
    let config = CollabConfig::load(config).map_err(|error| CliError::usage(format!("collab: {error}")))?;
    let data_dir = &config.data_dir;
    let folders =
        leftover_folders(data_dir, LEFTOVER_MIN_AGE).map_err(|error| CliError::failed(format!("collab: {error}")))?;
    let mut failed = 0usize;
    for folder in &folders {
        if dry_run {
            print_line(&format!("would remove {}", folder.display()))?;
            continue;
        }
        match remove_leftover_folder(data_dir, folder, LEFTOVER_MIN_AGE) {
            Ok(()) => print_line(&format!("removed {}", folder.display()))?,
            Err(error) => {
                failed += 1;
                eprintln!("collab: {error}");
            }
        }
    }
    let workspaces = data_dir.join("workspaces");
    if dry_run {
        eprintln!("{} leftover folder(s) to remove in {} (dry run)", folders.len(), workspaces.display());
    } else {
        eprintln!("removed {} leftover folder(s) in {}", folders.len() - failed, workspaces.display());
    }
    Ok(u8::from(failed > 0))
}

/// One signed request of the admin API.
#[derive(Debug, PartialEq, Eq)]
struct AdminRequest {
    method: &'static str,
    /// The path under the server's URL, with its path prefix (what is signed).
    path: String,
    body: String,
    reason: String,
}

/// The request for `command`.
///
/// @throws CliError - On a change without --reason or --confirm.
fn admin_request(prefix: &str, command: &AdminCommand) -> Result<AdminRequest, CliError> {
    let prefix = prefix.trim_end_matches('/');
    let change = |action: &str, change: &AccountChange| -> Result<AdminRequest, CliError> {
        if !change.dry_run && (change.reason.is_none() || change.confirm.is_none()) {
            return Err(CliError::usage(format!(
                "collab admin {action}: give --confirm (the account's email or name) and --reason, or --dry-run"
            )));
        }
        let mut body = serde_json::json!({ "dry_run": change.dry_run });
        if let Some(fields) = body.as_object_mut() {
            if let Some(confirm) = &change.confirm {
                fields.insert("confirm".into(), serde_json::json!(confirm));
            }
            if change.final_for_invite_account {
                fields.insert("final_for_invite_account".into(), serde_json::json!(true));
            }
        }
        Ok(AdminRequest {
            method: "POST",
            path: format!("{prefix}/v1/admin/accounts/{}/{action}", path_segment(&change.account)),
            body: body.to_string(),
            reason: change.reason.clone().unwrap_or_default(),
        })
    };
    Ok(match command {
        AdminCommand::Account { account } => AdminRequest {
            method: "GET",
            path: format!("{prefix}/v1/admin/accounts/{}", path_segment(account)),
            body: String::new(),
            reason: String::new(),
        },
        AdminCommand::Accounts { cursor, limit } => AdminRequest {
            method: "GET",
            path: match cursor {
                Some(cursor) => format!("{prefix}/v1/admin/accounts?cursor={}&limit={limit}", path_segment(cursor)),
                None => format!("{prefix}/v1/admin/accounts?limit={limit}"),
            },
            body: String::new(),
            reason: String::new(),
        },
        AdminCommand::Disable(c) => change("disable", c)?,
        AdminCommand::Enable(c) => change("enable", c)?,
        AdminCommand::Delete(c) => change("delete", c)?,
        AdminCommand::Closures { state } => AdminRequest {
            method: "GET",
            path: match state {
                Some(state) => format!("{prefix}/v1/admin/closures?state={}", path_segment(state)),
                None => format!("{prefix}/v1/admin/closures"),
            },
            body: String::new(),
            reason: String::new(),
        },
        AdminCommand::Close { kind, owner, action, confirm, reason, dry_run } => {
            if !dry_run && (reason.is_none() || confirm.is_none()) {
                return Err(CliError::usage(
                    "collab admin close: give --confirm (the name, or the id of an owner this server no longer has) and --reason, or --dry-run",
                ));
            }
            AdminRequest {
                method: "POST",
                path: format!("{prefix}/v1/admin/closures"),
                body: serde_json::json!({
                    "owner_kind": kind,
                    "owner_id": owner,
                    "action": action,
                    "confirm": confirm,
                    "dry_run": dry_run,
                })
                .to_string(),
                reason: reason.clone().unwrap_or_default(),
            }
        }
        AdminCommand::Retry { id, reason } => AdminRequest {
            method: "POST",
            path: format!("{prefix}/v1/admin/closures/retry"),
            body: match id {
                Some(id) => serde_json::json!({ "id": id }).to_string(),
                None => "{}".to_owned(),
            },
            reason: reason.clone(),
        },
    })
}

/// `text` safe in one path segment or query value (ids are plain, anything else is encoded).
fn path_segment(text: &str) -> String {
    percent_encode(text.trim())
}

/// Percent encoding of everything but `A-Z a-z 0-9 - . _ ~` (UTF-8 bytes).
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn admin_command(args: AdminArgs) -> Result<u8, CliError> {
    let setting = |given: Option<String>, variable: &str, what: &str| {
        given
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .or_else(|| env_value(variable))
            .ok_or_else(|| CliError::usage(format!("collab admin: give --{what} or set ${variable}")))
    };
    let server = setting(args.server, "GRAPHRT_COLLAB_ADMIN_URL", "server")?;
    let client = setting(args.client, "GRAPHRT_COLLAB_ADMIN_CLIENT", "client")?;
    let actor = setting(args.actor, "GRAPHRT_COLLAB_ADMIN_ACTOR", "actor")?;
    let key = env_value("GRAPHRT_COLLAB_ADMIN_KEY")
        .ok_or_else(|| CliError::usage("collab admin: set $GRAPHRT_COLLAB_ADMIN_KEY to the admin client's key"))?;
    let base = reqwest::Url::parse(&server)
        .map_err(|error| CliError::usage(format!("collab admin: --server {server} is not a URL: {error}")))?;
    let request = admin_request(base.path(), &args.command)?;
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| CliError::failed("the clock is before 1970"))?
        .as_secs();
    let mut random = [0u8; 8];
    use ring::rand::SecureRandom as _;
    ring::rand::SystemRandom::new().fill(&mut random).map_err(|_| CliError::failed("no system randomness"))?;
    let mut signed = graphrt_collab::server::admin::Signed {
        client,
        timestamp: timestamp.to_string(),
        actor,
        request_id: format!("cli-{}", crate::hex::to_hex(&random)),
        reason: percent_encode(&request.reason),
        signature: String::new(),
    };
    signed.signature =
        graphrt_collab::server::admin::sign(&key, &signed, request.method, &request.path, request.body.as_bytes());
    let url = format!("{}://{}{}", base.scheme(), base.authority(), request.path);
    let http = graphrt_util::client::ClientOptions::new()
        .timeout(std::time::Duration::from_secs(60))
        .no_redirects()
        .build()
        .map_err(|error| CliError::failed(format!("collab admin: {}", error.message())))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| CliError::failed(format!("cannot start runtime: {e}")))?;
    let (status, text) = runtime.block_on(async {
        let method = if request.method == "GET" { reqwest::Method::GET } else { reqwest::Method::POST };
        let mut builder = http
            .request(method, &url)
            .header("x-admin-client", &signed.client)
            .header("x-admin-timestamp", &signed.timestamp)
            .header("x-admin-actor", &signed.actor)
            .header("x-admin-request-id", &signed.request_id)
            .header("x-admin-reason", &signed.reason)
            .header("x-admin-signature", &signed.signature);
        if !request.body.is_empty() {
            builder = builder.header("content-type", "application/json").body(request.body.clone());
        }
        let response =
            builder.send().await.map_err(|error| CliError::failed(format!("collab admin: {}", error.without_url())))?;
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        Ok::<_, CliError>((status, text))
    })?;
    let pretty = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|value| serde_json::to_string_pretty(&value).ok())
        .unwrap_or(text);
    if (200..300).contains(&status) {
        print_line(&pretty)?;
        Ok(0)
    } else {
        Err(CliError::failed(format!("collab admin: the server answered {status}: {pretty}")))
    }
}

fn print_line(text: &str) -> Result<(), CliError> {
    use std::io::Write as _;
    writeln!(std::io::stdout().lock(), "{text}").map_err(|error| CliError::failed(error.to_string()))
}

/// Ctrl-C or SIGTERM.
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(term) => term,
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
    eprintln!("collab: shutting down, saving open projects");
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn change(dry_run: bool, confirm: Option<&str>, reason: Option<&str>) -> AccountChange {
        AccountChange {
            account: "acct_0123456789abcdef01234567".into(),
            confirm: confirm.map(str::to_owned),
            reason: reason.map(str::to_owned),
            dry_run,
            final_for_invite_account: false,
        }
    }

    #[test]
    fn a_change_needs_confirm_and_reason_unless_it_is_a_dry_run() {
        assert!(admin_request("/", &AdminCommand::Disable(change(false, Some("Ana"), None))).is_err());
        assert!(admin_request("/", &AdminCommand::Delete(change(false, None, Some("why")))).is_err());
        let dry = admin_request("/", &AdminCommand::Delete(change(true, None, None))).unwrap();
        assert_eq!(dry.body, r#"{"dry_run":true}"#);
        let real =
            admin_request("/collab/", &AdminCommand::Disable(change(false, Some("Ana"), Some("abuse")))).unwrap();
        assert_eq!(real.method, "POST");
        assert_eq!(real.path, "/collab/v1/admin/accounts/acct_0123456789abcdef01234567/disable");
        assert_eq!(real.reason, "abuse");
        let body: serde_json::Value = serde_json::from_str(&real.body).unwrap();
        assert_eq!(body, serde_json::json!({ "dry_run": false, "confirm": "Ana" }));
    }

    #[test]
    fn ids_and_reasons_are_encoded() {
        let shown = admin_request("/", &AdminCommand::Account { account: "../x".into() }).unwrap();
        assert_eq!(shown.path, "/v1/admin/accounts/..%2Fx");
        assert_eq!(percent_encode("Kompensasi gangguan, café"), "Kompensasi%20gangguan%2C%20caf%C3%A9");
        assert_eq!(graphrt_collab::server::admin::decode_reason(&percent_encode("café ok")), "café ok");
        let closures = admin_request("", &AdminCommand::Closures { state: Some("pending".into()) }).unwrap();
        assert_eq!(closures.path, "/v1/admin/closures?state=pending");
        let page =
            admin_request("/collab", &AdminCommand::Accounts { cursor: Some("acct_1".into()), limit: 50 }).unwrap();
        assert_eq!(page.path, "/collab/v1/admin/accounts?cursor=acct_1&limit=50");
    }
}
