//! The seeding commands: users, rooms and memberships, matching the Python CLI.

use std::env::VarError;
use std::fs;
use std::future::Future;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::serve::ListenerExt;
use clap::{Parser, Subcommand};
use thiserror::Error;
use tokio::net::TcpListener;
use tokio::signal::unix::SignalKind;
use uuid::Uuid;

use cocat_core::role::{Role, UnknownRole};

use crate::links::{Links, LinksError};
use crate::mail::{MailError, Mailer};
use crate::ratelimit::LoginLimit;
use crate::room::{RoomManager, StorageLimits};
use crate::{AppState, auth, db, import, oidc, ws};

#[derive(Debug, Parser)]
#[command(
    name = "cocat-server",
    about = "Serve cocat rooms and seed their database"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Create a user with an argon2 password.
    CreateUser {
        #[arg(long)]
        email: String,
        #[arg(long)]
        password: String,
        #[arg(long)]
        is_superuser: bool,
        #[arg(long = "db_path", default_value = "./test.db")]
        db_path: PathBuf,
    },
    /// Create a room owned by a user.
    CreateRoom {
        #[arg(long)]
        owner: String,
        #[arg(long = "room-id")]
        room_id: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long = "db_path", default_value = "./test.db")]
        db_path: PathBuf,
    },
    /// Add a user to an existing room.
    AddUserToRoom {
        #[arg(long)]
        email: String,
        #[arg(long = "room_id")]
        room_id: String,
        #[arg(long, default_value = "editor", value_parser = parse_role)]
        role: Role,
        #[arg(long = "db_path", default_value = "./test.db")]
        db_path: PathBuf,
    },
    /// Remove a user from a room.
    RemoveUserFromRoom {
        #[arg(long)]
        email: String,
        #[arg(long = "room_id")]
        room_id: String,
        #[arg(long = "db_path", default_value = "./test.db")]
        db_path: PathBuf,
    },
    /// Make a room member the owner of the room.
    SetRoomOwner {
        #[arg(long)]
        email: String,
        #[arg(long = "room_id")]
        room_id: String,
        #[arg(long = "db_path", default_value = "./test.db")]
        db_path: PathBuf,
    },
    /// Grant or revoke the administrator flag on an account. A running server applies it to
    /// open sockets within 30 seconds.
    SetSuperuser {
        #[arg(long)]
        email: String,
        #[arg(long)]
        revoke: bool,
        #[arg(long = "db_path", default_value = "./test.db")]
        db_path: PathBuf,
    },
    /// Mark an account a curator of the public catalogues, or no longer. A running server
    /// applies it to open sockets within 30 seconds.
    SetCurator {
        #[arg(long)]
        email: String,
        #[arg(long)]
        revoke: bool,
        #[arg(long = "db_path", default_value = "./test.db")]
        db_path: PathBuf,
    },
    /// Copy a running Python cocat deployment into this database.
    Import {
        #[arg(long = "update-dir", default_value = ".")]
        update_dir: PathBuf,
        #[arg(long = "db", default_value = "./test.db")]
        db_path: PathBuf,
        #[arg(long)]
        users: Option<PathBuf>,
        #[arg(long)]
        owner: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Serve room websockets until SIGINT or SIGTERM.
    Serve {
        #[arg(long, default_value = "localhost")]
        host: String,
        #[arg(long, default_value_t = 8000)]
        port: u16,
        #[arg(long = "update_dir")]
        update_dir: Option<PathBuf>,
        #[arg(long = "db_path", default_value = "./test.db")]
        db_path: PathBuf,
    },
}

#[derive(Debug, Error)]
pub enum CliError {
    #[error(transparent)]
    Db(#[from] db::DbError),
    #[error(transparent)]
    Auth(#[from] auth::AuthError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("no user with email {0}")]
    NoSuchUser(String),
    #[error("a room changes owner with set-room-owner only")]
    OwnerRole,
    #[error("{variable} must be a positive number of megabytes, got {value:?}")]
    InvalidSize {
        variable: &'static str,
        value: String,
    },
    #[error("COCAT_TRUSTED_PROXIES must be a non-negative integer, got {0:?}")]
    InvalidTrustedProxies(String),
    #[error(transparent)]
    Mail(#[from] MailError),
    #[error(transparent)]
    Telemetry(#[from] crate::telemetry::TelemetryError),
    #[error(transparent)]
    Links(#[from] LinksError),
    #[error("cannot build the catalogue providers' HTTP client: {0}")]
    Http(#[from] reqwest::Error),
    #[error(transparent)]
    Oidc(#[from] oidc::OidcError),
    #[error(transparent)]
    Import(#[from] import::ImportError),
    #[error("{0}")]
    WeakPassword(#[from] crate::password::WeakPassword),
    #[error(
        "the database {0} is missing but the storage folder holds projects: check the path and \
         the volume, or restore the database from a backup"
    )]
    MissingDatabase(PathBuf),
    #[error(transparent)]
    Store(#[from] cocat_core::store::StoreError),
}

pub async fn run() -> Result<(), CliError> {
    match Cli::parse().command {
        Command::CreateUser {
            email,
            password,
            is_superuser,
            db_path,
        } => create_user(&db_path, &email, &password, is_superuser).await,
        Command::CreateRoom {
            owner,
            room_id,
            name,
            db_path,
        } => create_room(&db_path, &owner, room_id, name).await,
        Command::AddUserToRoom {
            email,
            room_id,
            role,
            db_path,
        } => add_user_to_room(&db_path, &email, &room_id, role).await,
        Command::RemoveUserFromRoom {
            email,
            room_id,
            db_path,
        } => remove_user_from_room(&db_path, &email, &room_id).await,
        Command::SetRoomOwner {
            email,
            room_id,
            db_path,
        } => set_room_owner(&db_path, &email, &room_id).await,
        Command::SetSuperuser {
            email,
            revoke,
            db_path,
        } => set_superuser(&db_path, &email, revoke).await,
        Command::SetCurator {
            email,
            revoke,
            db_path,
        } => set_curator(&db_path, &email, revoke).await,
        Command::Import {
            update_dir,
            db_path,
            users,
            owner,
            dry_run,
        } => {
            let summary = import::run(
                &update_dir,
                &db_path,
                users.as_deref(),
                owner.as_deref(),
                dry_run,
            )
            .await?;
            for line in summary.lines(dry_run) {
                println!("{line}");
            }
            Ok(())
        }
        Command::Serve {
            host,
            port,
            update_dir,
            db_path,
        } => {
            serve(
                &host,
                port,
                update_dir.as_deref().unwrap_or(Path::new("")),
                &db_path,
            )
            .await
        }
    }
}

async fn create_user(
    db_path: &Path,
    email: &str,
    password: &str,
    is_superuser: bool,
) -> Result<(), CliError> {
    crate::password::check(password, email)?;
    let pool = db::open(db_path).await?;
    let id = db::create_user(&pool, email, password, is_superuser, true).await?;
    db::create_personal_room(&pool, id).await?;
    println!("User {email} created ({id})");
    Ok(())
}

async fn set_superuser(db_path: &Path, email: &str, revoke: bool) -> Result<(), CliError> {
    let pool = db::open(db_path).await?;
    let mut user = db::user_by_email(&pool, email)
        .await?
        .ok_or_else(|| CliError::NoSuchUser(email.to_owned()))?;
    user.is_superuser = !revoke;
    db::save_user(&pool, &user).await?;
    if revoke {
        println!("User {email} is no longer an administrator");
    } else {
        println!("User {email} is now an administrator");
    }
    Ok(())
}

async fn set_curator(db_path: &Path, email: &str, revoke: bool) -> Result<(), CliError> {
    let pool = db::open(db_path).await?;
    let user = db::user_by_email(&pool, email)
        .await?
        .ok_or_else(|| CliError::NoSuchUser(email.to_owned()))?;
    db::set_curator(&pool, user.id, !revoke).await?;
    match revoke {
        true => println!("User {email} is no longer a curator"),
        false => println!("User {email} is now a curator"),
    }
    Ok(())
}

async fn create_room(
    db_path: &Path,
    owner_email: &str,
    room_id: Option<String>,
    name: Option<String>,
) -> Result<(), CliError> {
    let pool = db::open(db_path).await?;
    let owner = db::user_by_email(&pool, owner_email)
        .await?
        .ok_or_else(|| CliError::NoSuchUser(owner_email.to_owned()))?;
    let room_id = room_id.unwrap_or_else(|| Uuid::new_v4().simple().to_string());
    let name = name.unwrap_or_else(|| room_id.clone());
    db::create_room(
        &pool,
        owner.id,
        &room_id,
        &name,
        db::ProjectKind::Catalogues,
    )
    .await?;
    println!("{room_id}");
    Ok(())
}

async fn add_user_to_room(
    db_path: &Path,
    email: &str,
    room_id: &str,
    role: Role,
) -> Result<(), CliError> {
    let pool = db::open(db_path).await?;
    let user = db::user_by_email(&pool, email)
        .await?
        .ok_or_else(|| CliError::NoSuchUser(email.to_owned()))?;
    if role == Role::Owner {
        return Err(CliError::OwnerRole);
    }
    let granted = db::add_member(&pool, room_id, user.id, role).await?;
    println!("User {email} is {} in room {room_id}", granted.as_str());
    Ok(())
}

async fn remove_user_from_room(db_path: &Path, email: &str, room_id: &str) -> Result<(), CliError> {
    let pool = db::open(db_path).await?;
    let user = db::user_by_email(&pool, email)
        .await?
        .ok_or_else(|| CliError::NoSuchUser(email.to_owned()))?;
    if db::role_in(&pool, room_id, user.id).await? == Some(Role::Owner) {
        return Err(CliError::OwnerRole);
    }
    if !db::remove_member(&pool, room_id, user.id).await? {
        return Err(db::DbError::NoSuchMembership {
            room_id: room_id.to_owned(),
            user_id: user.id,
        }
        .into());
    }
    println!("User {email} is no longer in room {room_id}");
    Ok(())
}

async fn set_room_owner(db_path: &Path, email: &str, room_id: &str) -> Result<(), CliError> {
    let pool = db::open(db_path).await?;
    let user = db::user_by_email(&pool, email)
        .await?
        .ok_or_else(|| CliError::NoSuchUser(email.to_owned()))?;
    db::set_owner(&pool, room_id, user.id).await?;
    println!("User {email} owns room {room_id}");
    Ok(())
}

async fn serve(host: &str, port: u16, update_dir: &Path, db_path: &Path) -> Result<(), CliError> {
    let budget = room_budget()?;
    let trusted_proxies = trusted_proxies()?;
    let env = |name: &str| std::env::var(name).ok();
    let mailer = Mailer::from_env(&env)?;
    let links = Links::from_env(&env)?;
    let oidc = oidc::discover(oidc::providers_from_env(&env)?, &links).await;
    if !update_dir.as_os_str().is_empty() {
        fs::create_dir_all(update_dir)?;
    }
    let _held = cocat_core::store::lock_dir(update_dir)?;
    check_database(db_path, update_dir)?;
    let pool = db::open(db_path).await?;
    db::refuse_reserved_ids(&pool).await?;
    crate::admin::restore_notice(&pool, &links).await?;
    crate::relay::store::stop_all(&pool).await?;
    let secret = auth::load_secret(db_path)?;
    let rooms = RoomManager::new(update_dir.to_owned(), budget).with_storage(storage_limits()?);
    let state = AppState {
        pool,
        secret,
        rooms: rooms.clone(),
        before_attach: None,
        login_limit: LoginLimit::new(trusted_proxies),
        mailer,
        links,
        oidc,
        web_dir: std::env::var_os("COCAT_WEB_DIR")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from),
        providers: Arc::new(crate::relay::providers()),
        http: crate::relay::http_client()?,
    };

    let listener = TcpListener::bind((host, port)).await?;
    let shutdown = shutdown_signal();
    crate::admin::record_start();
    let token = crate::telemetry::token_from_env(&|name| std::env::var(name).ok())?;
    if let Some(bind) = crate::telemetry::bind_from_env(&|name| std::env::var(name).ok())? {
        crate::telemetry::install(bind, token)?;
        let _sampler = crate::telemetry::spawn_sampler(state.clone());
    }
    let cut_short = crate::submissions::applying(&state.pool).await?;
    tokio::spawn(crate::submissions_api::finish_accepting(
        state.clone(),
        cut_short,
    ));
    let _role_checks = ws::spawn_role_checks(state.clone());
    let _round_deadlines = crate::rounds::spawn_deadlines(state.clone());
    let _relay_schedule = crate::relay::schedule::spawn_scheduler(state.clone());
    let _public_indexer = crate::public_search::spawn_indexer(state.clone());
    let _public_snapshot = crate::public_snapshot::spawn_refresher(state.clone());
    let address = listener.local_addr()?;
    println!("listening on {address}");
    tracing::info!(%address, "cocat-server serving");
    io::stdout().flush()?;

    axum::serve(
        listener.tap_io(ws::disable_nagle),
        ws::router(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await?;
    rooms.flush_all().await;
    let _ = writeln!(io::stdout(), "Cocat server stopped.");
    Ok(())
}

/// `COCAT_ROOM_MEMORY_BUDGET` is a positive number of megabytes; unset or empty means half
/// the memory the server may use, or no limit where that cannot be read.
fn room_budget() -> Result<Option<u64>, CliError> {
    match std::env::var("COCAT_ROOM_MEMORY_BUDGET") {
        Err(VarError::NotPresent) => Ok(default_budget()),
        Err(VarError::NotUnicode(_)) => Err(CliError::InvalidSize {
            variable: "COCAT_ROOM_MEMORY_BUDGET",
            value: "a non-unicode value".to_owned(),
        }),
        Ok(value) if value.trim().is_empty() => Ok(default_budget()),
        Ok(value) => positive_megabytes("COCAT_ROOM_MEMORY_BUDGET", &value).map(Some),
    }
}

/// Half of what the process may use, so the rest covers what the budget does not count
/// (sessions, caches, the allocator's slack).
fn default_budget() -> Option<u64> {
    let cgroup = fs::read_to_string("/sys/fs/cgroup/memory.max").ok();
    let meminfo = fs::read_to_string("/proc/meminfo").ok();
    let budget = half_of_memory(cgroup.as_deref(), meminfo.as_deref());
    if let Some(budget) = budget {
        tracing::info!(megabytes = budget / (1024 * 1024), "room memory budget");
    }
    budget
}

/// A container's cgroup limit (bytes, or `max`) wins over the machine's `MemTotal` (kB).
fn half_of_memory(cgroup: Option<&str>, meminfo: Option<&str>) -> Option<u64> {
    let limited = cgroup.and_then(|limit| limit.trim().parse::<u64>().ok());
    let machine = || {
        meminfo?
            .lines()
            .find_map(|line| line.strip_prefix("MemTotal:"))?
            .trim()
            .strip_suffix("kB")?
            .trim()
            .parse::<u64>()
            .ok()
            .map(|kilobytes| kilobytes.saturating_mul(1024))
    };
    limited.or_else(machine).map(|bytes| bytes / 2)
}

/// The room, owner and whole-file storage limits. All are megabytes; unset or empty means the default,
/// which is already in bytes.
fn storage_limits() -> Result<StorageLimits, CliError> {
    storage_limits_from(|name| std::env::var(name))
}

fn storage_limits_from(
    lookup: impl Fn(&str) -> Result<String, VarError>,
) -> Result<StorageLimits, CliError> {
    let defaults = StorageLimits::default();
    Ok(StorageLimits {
        room: megabytes(
            "COCAT_ROOM_MAX_MB",
            lookup("COCAT_ROOM_MAX_MB"),
            defaults.room,
        )?,
        owner: megabytes(
            "COCAT_OWNER_MAX_MB",
            lookup("COCAT_OWNER_MAX_MB"),
            defaults.owner,
        )?,
        file: megabytes(
            "COCAT_FILE_MAX_MB",
            lookup("COCAT_FILE_MAX_MB"),
            defaults.file,
        )?,
    })
}

fn megabytes(
    variable: &'static str,
    value: Result<String, VarError>,
    default: u64,
) -> Result<u64, CliError> {
    match value {
        Err(VarError::NotPresent) => Ok(default),
        Err(VarError::NotUnicode(_)) => Err(CliError::InvalidSize {
            variable,
            value: "a non-unicode value".to_owned(),
        }),
        Ok(value) if value.trim().is_empty() => Ok(default),
        Ok(value) => positive_megabytes(variable, &value),
    }
}

fn positive_megabytes(variable: &'static str, value: &str) -> Result<u64, CliError> {
    value
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|megabytes| *megabytes > 0)
        .map(|megabytes| megabytes.saturating_mul(1024 * 1024))
        .ok_or_else(|| CliError::InvalidSize {
            variable,
            value: value.to_owned(),
        })
}

/// `COCAT_TRUSTED_PROXIES` is how many proxies stand in front of the server; unset or empty
/// means the socket address is the client.
fn trusted_proxies() -> Result<usize, CliError> {
    let value = match std::env::var("COCAT_TRUSTED_PROXIES") {
        Ok(value) => value,
        Err(VarError::NotPresent) => return Ok(0),
        Err(VarError::NotUnicode(_)) => {
            return Err(CliError::InvalidTrustedProxies(
                "a non-unicode value".to_owned(),
            ));
        }
    };
    let value = value.trim();
    if value.is_empty() {
        return Ok(0);
    }
    value
        .parse::<usize>()
        .ok()
        .filter(|_| value.chars().all(|digit| digit.is_ascii_digit()))
        .ok_or_else(|| CliError::InvalidTrustedProxies(value.to_owned()))
}

/// Registers SIGINT and SIGTERM when it is called, not when it is first polled: the server
/// prints its address before serving, and a caller that signals on that line would
/// otherwise hit the default action and die instead of shutting down gracefully.
fn shutdown_signal() -> impl Future<Output = ()> {
    let interrupt = tokio::signal::unix::signal(SignalKind::interrupt());
    let terminate = tokio::signal::unix::signal(SignalKind::terminate());
    async move {
        let (mut interrupt, mut terminate) = match (interrupt, terminate) {
            (Ok(interrupt), Ok(terminate)) => (interrupt, terminate),
            _ => {
                tracing::warn!("cannot listen for SIGINT and SIGTERM");
                return std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    }
}

/// Refuses to start on project files without their database: a wrong path or an unmounted
/// volume would otherwise create an empty one, and every project would lose its owners.
fn check_database(db_path: &Path, update_dir: &Path) -> Result<(), CliError> {
    if db_path.exists() || !holds_projects(update_dir)? {
        return Ok(());
    }
    Err(CliError::MissingDatabase(db_path.to_owned()))
}

fn holds_projects(update_dir: &Path) -> Result<bool, CliError> {
    let dir = if update_dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        update_dir
    };
    for entry in fs::read_dir(dir)? {
        if cocat_core::store::room_id_from_file(&entry?.path()).is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn parse_role(value: &str) -> Result<Role, UnknownRole> {
    value.parse()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEMINFO: &str = "MemTotal:       16384 kB\nMemFree:        1024 kB\n";

    #[test]
    fn the_default_budget_is_half_the_machine() {
        assert_eq!(half_of_memory(None, Some(MEMINFO)), Some(8 * 1024 * 1024));
    }

    #[test]
    fn a_container_limit_wins_over_the_machine() {
        assert_eq!(half_of_memory(Some("4096\n"), Some(MEMINFO)), Some(2048));
    }

    #[test]
    fn an_unlimited_container_falls_back_to_the_machine() {
        assert_eq!(
            half_of_memory(Some("max\n"), Some(MEMINFO)),
            Some(8 * 1024 * 1024)
        );
    }

    #[test]
    fn an_unknown_machine_has_no_default_budget() {
        assert_eq!(half_of_memory(None, None), None);
        assert_eq!(half_of_memory(None, Some("garbage")), None);
    }

    #[test]
    fn a_missing_database_beside_project_files_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("storage");
        fs::create_dir(&storage).unwrap();
        let db = dir.path().join("cocat-rs.db");

        assert!(check_database(&db, &storage).is_ok(), "a first start");
        fs::write(storage.join("lab.y.h"), b"").unwrap();
        assert!(
            check_database(&db, &storage).is_ok(),
            "side files are no projects"
        );
        fs::write(storage.join("lab.y"), b"0.0.1\0").unwrap();
        let error = check_database(&db, &storage).unwrap_err();
        assert!(error.to_string().contains("cocat-rs.db"), "{error}");
        fs::write(&db, b"").unwrap();
        assert!(
            check_database(&db, &storage).is_ok(),
            "the database is there"
        );
    }

    #[test]
    fn storage_limits_default_without_env() {
        assert_eq!(
            storage_limits_from(|_| Err(VarError::NotPresent)).unwrap(),
            StorageLimits::default(),
            "an unset variable keeps the default in bytes"
        );
        assert_eq!(
            storage_limits_from(|name| {
                if name == "COCAT_ROOM_MAX_MB" {
                    Ok("1024".to_owned())
                } else {
                    Err(VarError::NotPresent)
                }
            })
            .unwrap()
            .room,
            1024 * 1024 * 1024,
            "a set value is read as megabytes"
        );
    }

    #[test]
    fn the_file_cap_defaults_to_twenty_megabytes_and_reads_megabytes() {
        let lookup = |value: Option<&'static str>| {
            move |name: &str| match (name, value) {
                ("COCAT_FILE_MAX_MB", Some(value)) => Ok(value.to_owned()),
                _ => Err(VarError::NotPresent),
            }
        };

        assert_eq!(
            storage_limits_from(lookup(None)).unwrap().file,
            20 * 1024 * 1024
        );
        assert_eq!(
            storage_limits_from(lookup(Some("1"))).unwrap().file,
            1024 * 1024
        );
        assert!(
            storage_limits_from(lookup(Some("0")))
                .unwrap_err()
                .to_string()
                .contains("COCAT_FILE_MAX_MB")
        );
    }

    #[test]
    fn limits_from_env() {
        let defaults = StorageLimits::default();
        assert_eq!(defaults.room, 1024 * 1024 * 1024, "the room default moved");
        assert_eq!(
            defaults.owner,
            5120 * 1024 * 1024,
            "the owner default moved"
        );
        assert_eq!(
            positive_megabytes("COCAT_ROOM_MAX_MB", "1024").unwrap(),
            1024 * 1024 * 1024,
            "a megabyte value is read as bytes"
        );
        for bad in ["0", "many", "-1"] {
            let message = positive_megabytes("COCAT_OWNER_MAX_MB", bad)
                .unwrap_err()
                .to_string();
            assert!(
                message.contains("COCAT_OWNER_MAX_MB"),
                "the error does not name the variable: {message}"
            );
        }
    }
}
