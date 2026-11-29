use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScreencastError {
    Cancelled,
    PortalUnavailable(String),
    Unsupported(String),
    Timeout(&'static str),
    Portal(String),
    Stream(String),
}

impl ScreencastError {
    pub fn is_cancelled(&self) -> bool {
        *self == Self::Cancelled
    }
}

impl fmt::Display for ScreencastError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => {
                formatter.write_str("screen sharing was cancelled in the system prompt")
            }
            Self::PortalUnavailable(detail) => {
                write!(
                    formatter,
                    "the ScreenCast portal is not available: {detail}"
                )
            }
            Self::Unsupported(detail) => {
                write!(formatter, "the ScreenCast portal does not support {detail}")
            }
            Self::Timeout(step) => {
                write!(
                    formatter,
                    "the ScreenCast portal did not finish {step} in time"
                )
            }
            Self::Portal(detail) => write!(formatter, "the ScreenCast portal failed: {detail}"),
            Self::Stream(detail) => write!(formatter, "the screen capture stream failed: {detail}"),
        }
    }
}

impl std::error::Error for ScreencastError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_each_failure_for_the_daemon_reply() {
        assert_eq!(
            ScreencastError::Cancelled.to_string(),
            "screen sharing was cancelled in the system prompt"
        );
        assert_eq!(
            ScreencastError::PortalUnavailable("no frontend".into()).to_string(),
            "the ScreenCast portal is not available: no frontend"
        );
        assert_eq!(
            ScreencastError::Unsupported("window sources".into()).to_string(),
            "the ScreenCast portal does not support window sources"
        );
        assert_eq!(
            ScreencastError::Timeout("creating a session").to_string(),
            "the ScreenCast portal did not finish creating a session in time"
        );
        assert_eq!(
            ScreencastError::Stream("no frame".into()).to_string(),
            "the screen capture stream failed: no frame"
        );
    }

    #[test]
    fn only_a_user_cancellation_counts_as_cancelled() {
        assert!(ScreencastError::Cancelled.is_cancelled());
        assert!(!ScreencastError::Portal("denied".into()).is_cancelled());
    }
}
