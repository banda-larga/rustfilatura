//! Log records of the native code, as trafilatura's modules emit them through `logging`.
//!
//! A record keeps the logger (module name), level, message template and arguments of the
//! `LOGGER.<level>(msg, *args)` call it reproduces; the Python package emits it through the
//! logger of the same module after the native call returns. Records are only made while the
//! calling thread has a capture open with a level threshold that some logger would accept
//! (`start`), so disabled log calls cost one thread-local read.

use std::cell::RefCell;

pub const DEBUG: u8 = 10;
pub const INFO: u8 = 20;
pub const WARNING: u8 = 30;
pub const ERROR: u8 = 40;

/// An argument of a log call (formatted by Python's `%` operator)
#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    None,
}

impl From<&str> for Arg {
    fn from(s: &str) -> Arg {
        Arg::Str(s.to_string())
    }
}
impl From<String> for Arg {
    fn from(s: String) -> Arg {
        Arg::Str(s)
    }
}
impl From<&String> for Arg {
    fn from(s: &String) -> Arg {
        Arg::Str(s.clone())
    }
}
impl From<Option<&str>> for Arg {
    fn from(s: Option<&str>) -> Arg {
        s.map_or(Arg::None, |v| Arg::Str(v.to_string()))
    }
}
impl From<&Option<String>> for Arg {
    fn from(s: &Option<String>) -> Arg {
        s.as_ref().map_or(Arg::None, |v| Arg::Str(v.clone()))
    }
}
impl From<Option<String>> for Arg {
    fn from(s: Option<String>) -> Arg {
        s.map_or(Arg::None, Arg::Str)
    }
}
impl From<i64> for Arg {
    fn from(v: i64) -> Arg {
        Arg::Int(v)
    }
}
impl From<usize> for Arg {
    fn from(v: usize) -> Arg {
        Arg::Int(v as i64)
    }
}
impl From<u16> for Arg {
    fn from(v: u16) -> Arg {
        Arg::Int(v as i64)
    }
}
impl From<i32> for Arg {
    fn from(v: i32) -> Arg {
        Arg::Int(v as i64)
    }
}
impl From<f64> for Arg {
    fn from(v: f64) -> Arg {
        Arg::Float(v)
    }
}
impl From<bool> for Arg {
    fn from(v: bool) -> Arg {
        Arg::Bool(v)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    /// module of the logger ("core", "downloads", ...)
    pub module: &'static str,
    pub level: u8,
    pub msg: &'static str,
    pub args: Vec<Arg>,
}

struct Capture {
    threshold: u8,
    records: Vec<Record>,
}

thread_local! {
    static CAPTURE: RefCell<Option<Capture>> = const { RefCell::new(None) };
}

/// Start recording the calling thread's records at `threshold` and above (replacing records
/// not taken yet).
pub fn start(threshold: u8) {
    CAPTURE.with(|c| *c.borrow_mut() = Some(Capture { threshold, records: Vec::new() }));
}

/// Stop recording and return the records, in order.
pub fn take() -> Vec<Record> {
    CAPTURE.with(|c| c.borrow_mut().take().map(|c| c.records).unwrap_or_default())
}

/// The calling thread's threshold, if recording (to start the same capture on worker threads)
pub fn threshold() -> Option<u8> {
    CAPTURE.with(|c| c.borrow().as_ref().map(|c| c.threshold))
}

/// Would a record at `level` be kept?
#[inline]
pub fn enabled(level: u8) -> bool {
    CAPTURE.with(|c| c.borrow().as_ref().is_some_and(|c| level >= c.threshold))
}

/// Keep a record (if its level is enabled).
pub fn record(module: &'static str, level: u8, msg: &'static str, args: Vec<Arg>) {
    CAPTURE.with(|c| {
        if let Some(c) = c.borrow_mut().as_mut() {
            if level >= c.threshold {
                c.records.push(Record { module, level, msg, args });
            }
        }
    });
}

/// Append records made on another thread (worker threads of the calling thread's call).
pub fn extend(records: Vec<Record>) {
    CAPTURE.with(|c| {
        if let Some(c) = c.borrow_mut().as_mut() {
            c.records.extend(records);
        }
    });
}

/// Run `f` on a worker thread with the given capture threshold, returning its records.
pub fn on_worker<R>(threshold: Option<u8>, f: impl FnOnce() -> R) -> (R, Vec<Record>) {
    match threshold {
        None => (f(), Vec::new()),
        Some(t) => {
            start(t);
            let r = f();
            (r, take())
        }
    }
}

/// `LOGGER.<level>(msg, *args)` of trafilatura's module `module`:
/// `pylog!(WARNING, "core", "discarding data: %s", url)`
#[macro_export]
macro_rules! pylog {
    ($level:ident, $module:expr, $msg:expr $(, $arg:expr)* $(,)?) => {
        if $crate::log::enabled($crate::log::$level) {
            $crate::log::record($module, $crate::log::$level, $msg, vec![$($crate::log::Arg::from($arg)),*]);
        }
    };
}
