use std::{
    ffi::OsString,
    process::{Command, Output},
};

fn run_with_server_addr(server_addr: Option<OsString>) -> std::io::Result<Output> {
    let mut command = server_command();
    command.env_remove("SERVER_ADDR");
    if let Some(server_addr) = server_addr {
        command.env("SERVER_ADDR", server_addr);
    }
    command.output()
}

fn assert_config_error(output: &Output, expected: &str) {
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stderr.trim_end(), format!("ferrisql-server: {expected}"));
}

fn server_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ferrisql-server"));
    command.env("SERVER_ADDR", "127.0.0.1:0");
    command.env("DB_HOST", "127.0.0.1");
    command.env("DB_PORT", "3306");
    command.env("DB_NAME", "test");
    command.env("DB_USER", "test");
    command.env("DB_PASSWORD", "test");
    command
}

#[test]
fn missing_server_addr_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let output = run_with_server_addr(None)?;
    assert_config_error(&output, "SERVER_ADDR is not set");
    Ok(())
}

#[test]
fn empty_server_addr_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    for value in ["", "   "] {
        let output = run_with_server_addr(Some(value.into()))?;
        assert_config_error(&output, "SERVER_ADDR is empty");
    }
    Ok(())
}

#[test]
fn invalid_server_addr_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    for value in ["127.0.0.1", "localhost:3000", "127.0.0.1:70000"] {
        let output = run_with_server_addr(Some(value.into()))?;
        assert_config_error(&output, "SERVER_ADDR is not a valid socket address");
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn non_unicode_server_addr_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::ffi::OsStringExt;

    let output = run_with_server_addr(Some(OsString::from_vec(vec![0xff, 0xfe])))?;
    assert_config_error(&output, "SERVER_ADDR is not valid UTF-8");
    Ok(())
}

#[test]
fn missing_database_fields_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
    for field in ["DB_HOST", "DB_PORT", "DB_NAME", "DB_USER", "DB_PASSWORD"] {
        let mut command = server_command();
        command.env_remove(field);
        let output = command.output()?;
        assert_config_error(&output, &format!("{field} is not set"));
    }
    Ok(())
}

#[test]
fn invalid_database_port_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    for port in ["0", "65536", "-1", "abc"] {
        let mut command = server_command();
        command.env("DB_PORT", port);
        let output = command.output()?;
        assert_config_error(&output, "DB_PORT must be between 1 and 65535");
    }
    Ok(())
}

#[test]
fn empty_database_fields_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
    for field in ["DB_HOST", "DB_PORT", "DB_NAME", "DB_USER"] {
        for value in ["", "   "] {
            let mut command = server_command();
            command.env(field, value);
            let output = command.output()?;
            assert_config_error(&output, &format!("{field} is empty"));
        }
    }

    let mut command = server_command();
    command.env("DB_PASSWORD", "");
    let output = command.output()?;
    assert_config_error(&output, "DB_PASSWORD is empty");
    Ok(())
}

#[cfg(unix)]
#[test]
fn non_unicode_database_field_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::ffi::OsStringExt;

    let mut command = server_command();
    command.env("DB_NAME", OsString::from_vec(vec![0xff, 0xfe]));
    let output = command.output()?;
    assert_config_error(&output, "DB_NAME is not valid UTF-8");
    Ok(())
}
