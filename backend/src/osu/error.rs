use std::fmt;

/// What went wrong with one call to osu!, before it is decided what that means for the caller
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// osu! answered with a status that isn't 2xx
    Status {
        status: u16,
        /// The `Retry-After` header, as osu! sent it
        retry_after: Option<String>,
    },
    /// osu! couldn't be reached or didn't answer in time
    Transport(String),
    /// osu! answered something the planner doesn't understand
    Unexpected(String),
    /// The call would have had to wait too long for its turn, see [`crate::osu::OsuWait`]
    GaveUp {
        message: String,
        /// The "too many requests" answer that made it wait, if this call got one
        refused: Option<Box<Failure>>,
    },
}

impl Failure {
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Status { status, .. } => Some(*status),
            _ => None,
        }
    }

    pub fn is_too_many_requests(&self) -> bool {
        self.status() == Some(429)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Status { status, .. } => write!(f, "osu! answered {status}"),
            Self::Transport(message) => write!(f, "osu! couldn't be reached: {message}"),
            Self::Unexpected(message) => write!(f, "osu! answered something unexpected: {message}"),
            Self::GaveUp { message, .. } => f.write_str(message),
        }
    }
}

impl std::error::Error for Failure {}

/// What a call to osu! means for the caller. Something osu! doesn't know is not an error, but `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OsuError {
    /// osu! no longer accepts the token, whoever it belongs to has to log in again
    LoginExpired,
    /// osu! gave no clear answer in time, the planner can try again later
    Unavailable {
        message: String,
        cause: Option<Failure>,
    },
}

impl OsuError {
    pub fn unavailable(message: impl Into<String>, cause: Failure) -> Self {
        Self::Unavailable {
            message: message.into(),
            cause: Some(cause),
        }
    }

    pub fn cause(&self) -> Option<&Failure> {
        match self {
            Self::LoginExpired => None,
            Self::Unavailable { cause, .. } => cause.as_ref(),
        }
    }
}

impl fmt::Display for OsuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LoginExpired => f.write_str("The osu! login expired"),
            Self::Unavailable {
                message,
                cause: Some(cause),
            } => write!(f, "{message}: {cause}"),
            Self::Unavailable {
                message,
                cause: None,
            } => f.write_str(message),
        }
    }
}

impl std::error::Error for OsuError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.cause().map(|it| it as _)
    }
}
