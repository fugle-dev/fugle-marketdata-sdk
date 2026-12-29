//! Reconnecting after a connection was lost, the same for both clients.

/// The reconnect that follows a lost connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Retry {
    /// The code of the Close that started it, if the server sent one with a
    /// code.
    pub(crate) code: Option<u16>,
}
