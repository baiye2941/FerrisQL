use std::{env::VarError, net::SocketAddr, num::NonZeroU16};

pub struct AppConfig {
    pub server_addr: SocketAddr,
    pub database: DatabaseConfig,
}

pub struct DatabaseConfig {
    pub(crate) host: String,
    pub(crate) port: NonZeroU16,
    pub(crate) name: String,
    pub(crate) user: String,
    pub(crate) password: String,
}
impl AppConfig {
    pub fn from_env() -> Result<Self, ConfigError> {
        let raw = std::env::var("SERVER_ADDR").map_err(|error| match error {
            VarError::NotPresent => ConfigError::MissingServerAddr,
            VarError::NotUnicode(_) => ConfigError::EnvironmentVariableValueNotUnicode,
        })?;

        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ConfigError::EmptyServerAddr);
        }
        let server_addr = trimmed
            .parse()
            .map_err(|_| ConfigError::InvalidServerAddr)?;

        let host = read_database_var("DB_HOST")?;
        let port = read_database_var("DB_PORT")?;
        let name = read_database_var("DB_NAME")?;
        let user = read_database_var("DB_USER")?;
        let password = read_database_var("DB_PASSWORD")?;

        let database = DatabaseConfig::from_parts(host, &port, name, user, password)?;

        Ok(Self {
            server_addr,
            database,
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("SERVER_ADDR is not set")]
    MissingServerAddr,

    #[error("SERVER_ADDR is empty")]
    EmptyServerAddr,

    #[error("SERVER_ADDR is not a valid socket address")]
    InvalidServerAddr,

    #[error("SERVER_ADDR is not valid UTF-8")]
    EnvironmentVariableValueNotUnicode,

    #[error("{0} is empty")]
    EmptyDatabaseField(&'static str),

    #[error("DB_PORT must be between 1 and 65535")]
    InvalidDatabasePort,

    #[error("{0} is not set")]
    MissingDatabaseField(&'static str),

    #[error("{0} is not valid UTF-8")]
    DatabaseFieldNotUnicode(&'static str),
}

impl DatabaseConfig {
    pub fn from_parts(
        host: String,
        port: &str,
        name: String,
        user: String,
        password: String,
    ) -> Result<Self, ConfigError> {
        let host = host.trim();
        if host.is_empty() {
            return Err(ConfigError::EmptyDatabaseField("DB_HOST"));
        }
        let port = port.trim();

        if port.is_empty() {
            return Err(ConfigError::EmptyDatabaseField("DB_PORT"));
        }

        let port = port
            .parse::<NonZeroU16>()
            .map_err(|_| ConfigError::InvalidDatabasePort)?;
        if name.trim().is_empty() {
            return Err(ConfigError::EmptyDatabaseField("DB_NAME"));
        }
        if user.trim().is_empty() {
            return Err(ConfigError::EmptyDatabaseField("DB_USER"));
        }
        if password.is_empty() {
            return Err(ConfigError::EmptyDatabaseField("DB_PASSWORD"));
        }
        Ok(Self {
            host: host.to_owned(),
            port,
            name,
            user,
            password,
        })
    }
}

fn read_database_var(key: &'static str) -> Result<String, ConfigError> {
    std::env::var(key).map_err(|error| match error {
        VarError::NotPresent => ConfigError::MissingDatabaseField(key),
        VarError::NotUnicode(_) => ConfigError::DatabaseFieldNotUnicode(key),
    })
}
