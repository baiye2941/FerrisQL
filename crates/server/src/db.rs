use sqlx::mysql::MySqlConnectOptions;

use crate::DatabaseConfig;

pub fn connect_options(config: &DatabaseConfig) -> MySqlConnectOptions {
    MySqlConnectOptions::new()
        .host(&config.host)
        .port(config.port.get())
        .database(&config.name)
        .username(&config.user)
        .password(&config.password)
}
