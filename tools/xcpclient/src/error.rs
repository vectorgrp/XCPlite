//-----------------------------------------------------------------------------
// Module error
// The error type of the library
//
// A variant for each case a program can act on, and Message for everything else.
// The low level (xcp_client) still returns Box<dyn Error>, see From<Box<dyn std::error::Error>>.

use crate::xcp_client::xcp::XcpError;

/// Error of the session level of xcpclient
#[non_exhaustive]
pub enum Error {
    /// Error response of the target or command timeout
    Xcp(XcpError),
    /// The operation needs a connection to the target
    NotConnected,
    /// The EPK of an A2L or ELF file differs from the EPK of the target
    EpkMismatch {
        /// EPK of the file
        file: String,
        /// EPK of the target
        target: String,
    },
    /// The target does not provide this file for an upload (A2L or ELF), with the text that says so. Any other failure of an
    /// upload is another error: a file which was not transferred may be there
    NotAvailable(String),
    /// None of the signals can be measured
    NothingToMeasure,
    /// The name is not a signal or parameter of the A2L file
    UnknownName(String),
    /// Error of a file or network operation
    Io(std::io::Error),
    /// Everything else, with its text
    Message(String),
}

/// Result with the error type of xcpclient
pub type Result<T> = std::result::Result<T, Error>;

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Xcp(e) => write!(f, "{}", e),
            Error::NotConnected => write!(f, "Not connected"),
            Error::EpkMismatch { file, target } => write!(f, "EPK mismatch: the file has EPK '{}', the target has EPK '{}'", file, target),
            Error::NotAvailable(message) => write!(f, "{}", message),
            Error::NothingToMeasure => write!(f, "None of the signals can be measured"),
            Error::UnknownName(name) => write!(f, "'{}' is not a signal or parameter of the A2L file", name),
            Error::Io(e) => write!(f, "{}", e),
            Error::Message(message) => write!(f, "{}", message),
        }
    }
}

// The text, not the variant: a program which returns the error from main prints this
impl std::fmt::Debug for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Xcp(e) => Some(e),
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<XcpError> for Error {
    fn from(e: XcpError) -> Error {
        Error::Xcp(e)
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(e)
    }
}

impl From<String> for Error {
    fn from(message: String) -> Error {
        Error::Message(message)
    }
}

impl From<&str> for Error {
    fn from(message: &str) -> Error {
        Error::Message(message.to_string())
    }
}

// An error of the low level keeps its kind: XCP error, I/O error or an error of this type, everything else is its text
impl From<Box<dyn std::error::Error>> for Error {
    fn from(e: Box<dyn std::error::Error>) -> Error {
        let e = match e.downcast::<Error>() {
            Ok(e) => return *e,
            Err(e) => e,
        };
        let e = match e.downcast::<XcpError>() {
            Ok(e) => return Error::Xcp(*e),
            Err(e) => e,
        };
        match e.downcast::<std::io::Error>() {
            Ok(e) => Error::Io(*e),
            Err(e) => Error::Message(e.to_string()),
        }
    }
}

// An error of the registry is its text
impl From<xcp_registry::RegistryError> for Error {
    fn from(e: xcp_registry::RegistryError) -> Error {
        Error::Message(e.to_string())
    }
}

//-----------------------------------------------------------------------------
// Tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xcp_client::xcp::ERROR_CMD_TIMEOUT;

    // An error which comes boxed from the low level keeps its kind
    #[test]
    fn test_from_boxed_error() {
        let boxed: Box<dyn std::error::Error> = Box::new(XcpError::new(ERROR_CMD_TIMEOUT, 0xFF));
        assert!(matches!(Error::from(boxed), Error::Xcp(e) if e.get_error_code() == ERROR_CMD_TIMEOUT));

        let boxed: Box<dyn std::error::Error> = Box::new(std::io::Error::other("disk"));
        assert!(matches!(Error::from(boxed), Error::Io(_)));

        let boxed: Box<dyn std::error::Error> = Box::new(Error::NothingToMeasure);
        assert!(matches!(Error::from(boxed), Error::NothingToMeasure));

        let boxed: Box<dyn std::error::Error> = Box::new(Error::NotAvailable("no file".to_string()));
        assert!(matches!(Error::from(boxed), Error::NotAvailable(_)));

        let boxed: Box<dyn std::error::Error> = "text".into();
        assert!(matches!(Error::from(boxed), Error::Message(message) if message == "text"));
    }

    // Debug is the text, a program which returns the error from main prints it
    #[test]
    fn test_text() {
        let e = Error::EpkMismatch {
            file: "V1".to_string(),
            target: "V2".to_string(),
        };
        assert_eq!(e.to_string(), "EPK mismatch: the file has EPK 'V1', the target has EPK 'V2'");
        assert_eq!(format!("{:?}", e), e.to_string());
        assert_eq!(Error::from("text").to_string(), "text");
        assert_eq!(Error::UnknownName("x".to_string()).to_string(), "'x' is not a signal or parameter of the A2L file");
    }

    // The error can cross a thread or task boundary
    #[test]
    fn test_send_sync() {
        fn assert_send_sync<T: Send + Sync + 'static>() {}
        assert_send_sync::<Error>();
    }
}
