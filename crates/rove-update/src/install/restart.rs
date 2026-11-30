//! Carry native arguments through the installer's waiting process without shell parsing.
use std::{ffi::OsString, io, process::Command};

const COUNT: &str = "ROVE_UPDATE_RESTART_ARG_COUNT";

fn argument_key(index: usize) -> String {
    format!("ROVE_UPDATE_RESTART_ARG_{index}")
}

#[cfg(any(windows, test))]
pub(super) fn carry_arguments(command: &mut Command, args: impl Iterator<Item = OsString>) {
    let mut count = 0;
    for arg in args {
        command.env(argument_key(count), arg);
        count += 1;
    }
    if count == 0 {
        command.env_remove(COUNT);
    } else {
        command.env(COUNT, count.to_string());
    }
}

/// The installation command starts the new executable without arguments. Launch it once
/// with the original native argument vector, so all normal startup consumers see it.
pub fn restore_launch_arguments() -> io::Result<bool> {
    if std::env::args_os().nth(1).is_some() {
        return Ok(false);
    }
    let Some(count) = std::env::var_os(COUNT) else {
        return Ok(false);
    };
    let count: usize = count
        .to_str()
        .and_then(|s| s.parse().ok())
        .filter(|&n| n <= 32767)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, COUNT))?;
    if count == 0 {
        return Ok(false);
    }
    let mut child = Command::new(std::env::current_exe()?);
    child.env_remove(COUNT);
    for index in 0..count {
        let key = argument_key(index);
        let arg = std::env::var_os(&key)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, key.clone()))?;
        child.arg(arg).env_remove(key);
    }
    child.spawn()?;
    Ok(true)
}
