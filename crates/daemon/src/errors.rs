//! [Claude] The error meant for the person using Voice Control MCP, whose message is shown as it is.

use std::fmt;

/// [Claude] Represents an error meant for the person using Voice Control MCP: its message is shown as it is, with a
/// [Claude] status like those of HTTP (400 for a bad request, 404 for something missing, 409 for a conflict).
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceControlError {
    pub message: String,
    pub status: u16,
}

impl VoiceControlError {
    pub fn new(message: impl Into<String>) -> Self {
        VoiceControlError {
            message: message.into(),
            status: 400,
        }
    }

    pub fn with_status(message: impl Into<String>, status: u16) -> Self {
        VoiceControlError {
            message: message.into(),
            status,
        }
    }
}

impl fmt::Display for VoiceControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for VoiceControlError {}

pub type Result<T> = std::result::Result<T, VoiceControlError>;
