use thiserror::Error;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("network error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("{}", graph_message(.status, .code, .message))]
    Graph { status: u16, code: String, message: String },
    #[error("sign-in failed: {0}")]
    Auth(String),
    #[error("{0}")]
    ConsentRequired(String),
    #[error("your session has expired: sign in again")]
    SessionExpired,
    #[error("not signed in")]
    NotSignedIn,
    #[error("sign-in timed out: the browser did not come back to Teams+ within 5 minutes")]
    Timeout,
    #[error("credential store error: {0}")]
    Store(String),
    #[error("refused an unexpected identifier or address: {0}")]
    InvalidId(String),
    #[error("{0}")]
    Rejected(String),
    #[error("calls are not available: {0}")]
    Calling(String),
    #[error("local I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("unexpected response from Microsoft: {0}")]
    Json(#[from] serde_json::Error),
}

fn graph_message(status: &u16, code: &str, message: &str) -> String {
    let hint = match status {
        401 => " Sign in again.",
        403 => " The app registration may be missing a permission, or an administrator has not approved it yet.",
        404 => " It may have been deleted, or you no longer have access to it.",
        429 => " Microsoft is limiting requests; Teams+ slows down and tries again.",
        _ => "",
    };
    format!("Microsoft Graph returned {status} ({code}): {}.{hint}", message.trim().trim_end_matches('.'))
}
