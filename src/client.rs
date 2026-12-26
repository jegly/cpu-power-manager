//! Asks the root helper to make a change.

use crate::tlp;
use std::process::Command;

pub enum Error {
    /// The password window was closed.
    Cancelled,
    Failed(String),
}

/// Runs the helper through pkexec and waits for it.
pub fn run_helper(args: &[String]) -> Result<(), Error> {
    let output = Command::new("pkexec")
        .arg(tlp::HELPER)
        .args(args)
        .output()
        .map_err(|error| Error::Failed(format!("Could not start pkexec: {error}")))?;
    match output.status.code() {
        Some(0) => Ok(()),
        // pkexec's own codes: 126 is a closed password window, 127 is no permission.
        Some(126) => Err(Error::Cancelled),
        _ => {
            let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
            Err(Error::Failed(if message.is_empty() {
                "The change could not be made".to_string()
            } else {
                message
            }))
        }
    }
}
