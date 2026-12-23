use ferrisql_server::{ConfigError, DatabaseConfig, connect_options};

fn parts(
    host: &str,
    port: &str,
    name: &str,
    user: &str,
    password: &str,
) -> Result<DatabaseConfig, ConfigError> {
    DatabaseConfig::from_parts(
        host.to_owned(),
        port,
        name.to_owned(),
        user.to_owned(),
        password.to_owned(),
    )
}

#[test]
fn valid_database_config_builds_connect_options() -> Result<(), ConfigError> {
    let config = parts("127.0.0.1", "3307", "test", "test", "123")?;

    let options = connect_options(&config);

    assert_eq!(options.get_host(), "127.0.0.1");
    assert_eq!(options.get_port(), 3307);
    assert_eq!(options.get_database(), Some("test"));
    assert_eq!(options.get_username(), "test");

    Ok(())
}

#[test]
fn invalid_database_ports_are_rejected() {
    for port in ["0", "65536", "-1", "abc"] {
        assert!(matches!(
            parts("127.0.0.1", port, "test", "test", "123"),
            Err(ConfigError::InvalidDatabasePort)
        ));
    }
}

#[test]
fn database_port_boundaries_are_accepted() -> Result<(), ConfigError> {
    for (port, expected) in [("1", 1_u16), ("65535", 65535_u16)] {
        let config = parts("127.0.0.1", port, "test", "test", "123")?;

        let options = connect_options(&config);
        assert_eq!(options.get_port(), expected);
    }
    Ok(())
}

#[test]
fn empty_database_fields_are_rejected() {
    for field in ["", "   "] {
        assert!(matches!(
            parts(field, "3307", "test", "test", "123"),
            Err(ConfigError::EmptyDatabaseField("DB_HOST"))
        ));
        assert!(matches!(
            parts("127.0.0.1", field, "test", "test", "123"),
            Err(ConfigError::EmptyDatabaseField("DB_PORT"))
        ));
        assert!(matches!(
            parts("127.0.0.1", "3307", field, "test", "123"),
            Err(ConfigError::EmptyDatabaseField("DB_NAME"))
        ));
        assert!(matches!(
            parts("127.0.0.1", "3307", "test", field, "123"),
            Err(ConfigError::EmptyDatabaseField("DB_USER"))
        ));
    }

    assert!(matches!(
        parts("127.0.0.1", "3307", "test", "test", ""),
        Err(ConfigError::EmptyDatabaseField("DB_PASSWORD"))
    ));
}

#[test]
fn legal_fields_keep_original_values() -> Result<(), ConfigError> {
    let config = parts(
        " db.example.com ",
        " 3306 ",
        " test db ",
        " user name ",
        " pass word ",
    )?;

    let options = connect_options(&config);

    assert_eq!(options.get_host(), "db.example.com");
    assert_eq!(options.get_port(), 3306);
    assert_eq!(options.get_database(), Some(" test db "));
    assert_eq!(options.get_username(), " user name ");

    Ok(())
}
