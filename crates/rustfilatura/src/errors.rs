//! Python-like exception kinds, so that `try/except` blocks of the original code
//! can be reproduced exactly (which exceptions are caught where).

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorKind {
    /// ValueError (includes UnicodeError subclasses)
    Value,
    /// TypeError
    Type,
    /// KeyError
    Key,
    /// IndexError
    Index,
    /// AssertionError
    Assertion,
    /// lxml.etree.XPathEvalError / XPathSyntaxError (LxmlError, not ValueError)
    XPath,
    /// lxml.etree.ParserError / XMLSyntaxError
    Parser,
    /// json.JSONDecodeError (subclass of ValueError)
    JsonDecode,
    /// re.error (raised by a bad regular expression)
    Regex,
    /// OverflowError
    Overflow,
    /// OSError
    OS,
    /// FileNotFoundError
    FileNotFound,
    /// LookupError (unknown encoding)
    Lookup,
    /// AttributeError
    Attribute,
    /// RuntimeError / other
    Runtime,
    /// UnicodeEncodeError('utf-8', string, start, end, 'surrogates not allowed'): a string with
    /// lone surrogates given to lxml; the message holds "start\0end\0string"
    UnicodeEncode,
}

#[derive(Debug, Clone)]
pub struct Error {
    pub kind: ErrorKind,
    pub msg: String,
}

impl Error {
    pub fn new(kind: ErrorKind, msg: impl Into<String>) -> Self {
        Error { kind, msg: msg.into() }
    }
    pub fn value(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Value, msg)
    }
    pub fn type_(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Type, msg)
    }
    pub fn key(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Key, msg)
    }
    pub fn assertion(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Assertion, msg)
    }
    pub fn xpath(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::XPath, msg)
    }
    pub fn parser(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Parser, msg)
    }
    /// `except ValueError` semantics (JSONDecodeError, UnicodeError are ValueErrors).
    pub fn is_value_error(&self) -> bool {
        matches!(self.kind, ErrorKind::Value | ErrorKind::JsonDecode | ErrorKind::UnicodeEncode)
    }
    /// `except (TypeError, ValueError)`
    pub fn is_type_or_value_error(&self) -> bool {
        self.is_value_error() || self.kind == ErrorKind::Type
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.msg)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;
