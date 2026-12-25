//! The daemon's Unix socket: JSON-RPC 2.0, one message per line (docs/protocol.md).
//!
//! No thread and no runtime: the daemon's loop calls [`Server::serve`] where it used to sleep.
//! Nothing here blocks. Every socket is non-blocking, a client that is slow, silent or sends
//! rubbish only ever costs its own connection, and the time spent on requests is capped, so
//! the scan is never late by more than one request.

use std::collections::BTreeSet;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::{log, user};

/// Longest request line, the line break included.
pub const MAX_LINE: usize = 256 * 1024;
/// From the first byte of a line to its end.
const LINE_TIMEOUT: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 5000 });
const MAX_CONNECTIONS: usize = 64;
/// Per user other than root, so that one user cannot take every place.
const MAX_PER_USER: usize = 16;
/// A connection that neither asks nor listens.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// Answers and events a client has not collected.
const MAX_OUTPUT: usize = 4 * 1024 * 1024;
/// Time for requests per `WINDOW`, all clients together.
const BUDGET: Duration = Duration::from_millis(200);
const WINDOW: Duration = Duration::from_secs(1);
/// A connection that is to be closed gets this long to collect the reason.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// The events a client can subscribe to.
pub const EVENTS: [&str; 6] = [
    "game_started",
    "game_changed",
    "game_ended",
    "setting_changed",
    "gamemode_changed",
    "config_changed",
];

/// The stable error codes of the protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    ParseError,
    InvalidRequest,
    MethodNotFound,
    InvalidParams,
    InternalError,
    PermissionDenied,
    InvalidProfile,
    InvalidPattern,
    NotFound,
    ReadOnly,
    Conflict,
    StorageFailed,
    StateInvalid,
    TooLarge,
    TooManyConnections,
    Timeout,
    #[cfg(feature = "measure")]
    Busy,
    #[cfg(feature = "measure")]
    NotWritten,
}

impl ErrorKind {
    pub fn code(self) -> i64 {
        match self {
            ErrorKind::ParseError => -32700,
            ErrorKind::InvalidRequest => -32600,
            ErrorKind::MethodNotFound => -32601,
            ErrorKind::InvalidParams => -32602,
            ErrorKind::InternalError => -32603,
            ErrorKind::PermissionDenied => 1,
            ErrorKind::InvalidProfile => 2,
            ErrorKind::InvalidPattern => 3,
            ErrorKind::NotFound => 4,
            ErrorKind::ReadOnly => 5,
            ErrorKind::Conflict => 6,
            ErrorKind::StorageFailed => 7,
            ErrorKind::StateInvalid => 8,
            ErrorKind::TooLarge => 9,
            ErrorKind::TooManyConnections => 10,
            ErrorKind::Timeout => 11,
            #[cfg(feature = "measure")]
            ErrorKind::Busy => 12,
            #[cfg(feature = "measure")]
            ErrorKind::NotWritten => 13,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            ErrorKind::ParseError => "parse_error",
            ErrorKind::InvalidRequest => "invalid_request",
            ErrorKind::MethodNotFound => "method_not_found",
            ErrorKind::InvalidParams => "invalid_params",
            ErrorKind::InternalError => "internal_error",
            ErrorKind::PermissionDenied => "permission_denied",
            ErrorKind::InvalidProfile => "invalid_profile",
            ErrorKind::InvalidPattern => "invalid_pattern",
            ErrorKind::NotFound => "not_found",
            ErrorKind::ReadOnly => "read_only",
            ErrorKind::Conflict => "conflict",
            ErrorKind::StorageFailed => "storage_failed",
            ErrorKind::StateInvalid => "state_invalid",
            ErrorKind::TooLarge => "too_large",
            ErrorKind::TooManyConnections => "too_many_connections",
            ErrorKind::Timeout => "timeout",
            #[cfg(feature = "measure")]
            ErrorKind::Busy => "busy",
            #[cfg(feature = "measure")]
            ErrorKind::NotWritten => "not_written",
        }
    }
}

/// Why a request failed.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub kind: ErrorKind,
    pub message: String,
}

impl RpcError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> RpcError {
        RpcError {
            kind,
            message: message.into(),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "code": self.kind.code(),
            "message": self.message,
            "data": {"name": self.kind.name()},
        })
    }
}

/// The process at the other end, as the kernel vouches for it at the time it connected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub uid: u32,
    pub gid: u32,
    /// Its supplementary groups.
    pub groups: Vec<u32>,
    /// Which connection this is, unique while the daemon runs: what a connection holds (a
    /// temporary override) ends when it closes (`Server::take_closed`).
    pub connection: u64,
}

impl Peer {
    /// May this process change anything? Root may, the user the daemon runs as may (that is
    /// root too, except for a daemon someone runs for themselves), and so may a process that
    /// has the administrators' group among its groups. `admin_gid` is None where the system
    /// has no such group.
    pub fn may_write(&self, daemon_uid: u32, admin_gid: Option<u32>) -> bool {
        self.uid == 0
            || self.uid == daemon_uid
            || admin_gid.is_some_and(|gid| self.gid == gid || self.groups.contains(&gid))
    }
}

/// Answers a request: the peer, the method, its parameters.
pub type Handler<'a> = dyn FnMut(&Peer, &str, Map<String, Value>) -> Result<Value, RpcError> + 'a;

struct Connection {
    stream: UnixStream,
    peer: Peer,
    input: Vec<u8>,
    /// When the first byte of the line in `input` that is not finished yet arrived.
    line_began: Option<Instant>,
    output: Vec<u8>,
    last_request: Instant,
    /// The events the client subscribed to.
    events: BTreeSet<String>,
    /// The client is done sending, or the connection is broken.
    ended: bool,
    /// Close once the output is out, at the latest at this time.
    close_by: Option<Instant>,
}

impl Connection {
    fn has_line(&self) -> bool {
        self.input.contains(&b'\n')
    }

    /// The next complete line, without its line break.
    fn take_line(&mut self) -> Option<Vec<u8>> {
        let end = self.input.iter().position(|byte| *byte == b'\n')?;
        let mut line: Vec<u8> = self.input.drain(..=end).collect();
        line.pop();
        // what is left is the beginning of a line that began with the bytes read last
        self.line_began = (!self.input.is_empty()).then(Instant::now);
        Some(line)
    }

    /// Take what the client sent, as far as there is room for it. A complete line waits to
    /// be answered before more is read, so the buffer holds one line and a bit at most.
    fn read(&mut self) {
        let mut chunk = [0u8; 16 * 1024];
        while !self.has_line() && self.input.len() <= MAX_LINE {
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    self.ended = true;
                    return;
                }
                Ok(count) => {
                    if self.input.is_empty() {
                        self.line_began = Some(Instant::now());
                    }
                    self.input.extend_from_slice(&chunk[..count]);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => {
                    self.ended = true;
                    return;
                }
            }
        }
    }

    fn queue(&mut self, message: &Value) {
        if self.output.len() > MAX_OUTPUT {
            return; // already more than the client may leave lying; it is closed below
        }
        // serde_json escapes line breaks inside strings, so the message is one line
        self.output
            .extend_from_slice(message.to_string().as_bytes());
        self.output.push(b'\n');
    }

    /// Send what the socket takes now; the rest stays queued.
    fn flush(&mut self) {
        while !self.output.is_empty() {
            match self.stream.write(&self.output) {
                Ok(0) => {
                    self.ended = true;
                    self.output.clear();
                }
                Ok(count) => {
                    self.output.drain(..count);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => {
                    self.ended = true;
                    self.output.clear();
                }
            }
        }
    }

    fn close_with(&mut self, kind: ErrorKind, message: &str, now: Instant) {
        self.queue(&reply(Value::Null, Err(RpcError::new(kind, message))));
        self.input.clear();
        self.line_began = None;
        self.close_by = Some(now + CLOSE_TIMEOUT);
    }

    /// Is there nothing left to do for this connection?
    fn finished(&self, now: Instant) -> bool {
        if self.output.len() > MAX_OUTPUT {
            return true;
        }
        match self.close_by {
            Some(deadline) => self.output.is_empty() || self.ended || now >= deadline,
            None => self.ended && !self.has_line() && self.output.is_empty(),
        }
    }
}

fn reply(id: Value, result: Result<Value, RpcError>) -> Value {
    match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error.to_json()}),
    }
}

/// A request line taken apart: its id (None: a notification, which gets no answer), the
/// method and the parameters.
pub(crate) type Request = (Option<Value>, String, Map<String, Value>);

pub(crate) fn parse_request(line: &[u8]) -> Result<Request, (Value, RpcError)> {
    let invalid = |id: Value, kind, message: &str| Err((id, RpcError::new(kind, message)));
    let value: Value = match serde_json::from_slice(line) {
        Ok(value) => value,
        Err(error) => {
            let message = format!("not JSON: {error}");
            return invalid(Value::Null, ErrorKind::ParseError, &message);
        }
    };
    let Value::Object(mut request) = value else {
        let what = if value.is_array() {
            "batches are not supported, send one request per line"
        } else {
            "a request is a JSON object"
        };
        return invalid(Value::Null, ErrorKind::InvalidRequest, what);
    };
    let id = match request.remove("id") {
        None => None,
        Some(id) if id.is_string() || id.is_number() || id.is_null() => Some(id),
        Some(_) => {
            let what = "'id' must be a number or a string";
            return invalid(Value::Null, ErrorKind::InvalidRequest, what);
        }
    };
    let known = id.clone().unwrap_or(Value::Null);
    match request.remove("jsonrpc") {
        None => {}
        Some(Value::String(version)) if version == "2.0" => {}
        Some(_) => {
            return invalid(
                known,
                ErrorKind::InvalidRequest,
                "'jsonrpc' must be \"2.0\"",
            )
        }
    }
    let Some(Value::String(method)) = request.remove("method") else {
        let what = "'method' is missing or not a string";
        return invalid(known, ErrorKind::InvalidRequest, what);
    };
    let params = match request.remove("params") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(params)) => params,
        Some(_) => {
            let what = "'params' must be an object";
            return invalid(known, ErrorKind::InvalidParams, what);
        }
    };
    if let Some(key) = request.keys().next() {
        let what = format!("unknown key '{key}' in the request");
        return invalid(known, ErrorKind::InvalidRequest, &what);
    }
    Ok((id, method, params))
}

/// `subscribe` and `unsubscribe` belong to the connection, so they are answered here.
fn subscription(
    events: &mut BTreeSet<String>,
    method: &str,
    params: &Map<String, Value>,
) -> Result<Value, RpcError> {
    let invalid = |message: String| Err(RpcError::new(ErrorKind::InvalidParams, message));
    if method == "unsubscribe" {
        if let Some(key) = params.keys().next() {
            return invalid(format!("unknown parameter '{key}'"));
        }
        events.clear();
        return Ok(json!({"subscribed": []}));
    }
    if let Some(key) = params.keys().find(|key| *key != "events") {
        return invalid(format!("unknown parameter '{key}'"));
    }
    let wanted: BTreeSet<String> = match params.get("events") {
        None | Some(Value::Null) => EVENTS.iter().map(|event| event.to_string()).collect(),
        Some(Value::Array(names)) => {
            let mut wanted = BTreeSet::new();
            for name in names {
                match name.as_str() {
                    Some(name) if EVENTS.contains(&name) => wanted.insert(name.to_string()),
                    _ => return invalid(format!("unknown event {name}")),
                };
            }
            wanted
        }
        Some(_) => return invalid("'events' must be an array of event names".to_string()),
    };
    *events = wanted;
    // in the order of the protocol, not of the alphabet
    let subscribed: Vec<&str> = EVENTS
        .iter()
        .copied()
        .filter(|event| events.contains(*event))
        .collect();
    Ok(json!({ "subscribed": subscribed }))
}

pub struct Server {
    listener: UnixListener,
    path: PathBuf,
    connections: Vec<Connection>,
    /// Whose turn it is first, so that no connection is always served last.
    turn: usize,
    window: Instant,
    spent: Duration,
    /// The number of the next connection (`Peer::connection`).
    next_connection: u64,
    #[cfg(feature = "measure")]
    /// Connections that were closed since `take_closed`.
    closed: Vec<u64>,
}

impl Server {
    /// Listen at `path`, for everyone: who may do what is decided per request. A socket file
    /// left behind by a previous daemon is replaced.
    pub fn bind(path: &Path) -> io::Result<Server> {
        match std::fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666))?;
        listener.set_nonblocking(true)?;
        Ok(Server {
            listener,
            path: path.to_path_buf(),
            connections: Vec::new(),
            turn: 0,
            window: Instant::now(),
            spent: Duration::ZERO,
            next_connection: 1,
            #[cfg(feature = "measure")]
            closed: Vec::new(),
        })
    }

    #[cfg(test)]
    fn has_subscribers(&self) -> bool {
        self.connections.iter().any(|c| !c.events.is_empty())
    }

    /// Send an event to everyone who subscribed to it.
    pub fn publish(&mut self, event: &str, data: Value) {
        let message = json!({
            "jsonrpc": "2.0",
            "method": "event",
            "params": {"event": event, "data": data},
        });
        for connection in &mut self.connections {
            if connection.close_by.is_none() && connection.events.contains(event) {
                connection.queue(&message);
                connection.flush();
            }
        }
    }

    /// Wait for clients for at most `timeout` and serve what they sent: at most one request
    /// per connection, and none once the time for requests is used up. Returns as soon as
    /// something was done, so the caller decides how long this goes on. `watched` are waited on
    /// too (the pidfds of the games' processes); returns whether one of them turned readable.
    pub fn serve(&mut self, timeout: Duration, watched: &[RawFd], handle: &mut Handler) -> bool {
        let mut now = Instant::now();
        if now.saturating_duration_since(self.window) >= WINDOW {
            self.window = now;
            self.spent = Duration::ZERO;
        }
        let may_work = self.spent < BUDGET;
        let waiting = may_work && self.connections.iter().any(Connection::has_line);

        let mut fds = vec![libc::pollfd {
            fd: self.listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        }];
        fds.extend(self.connections.iter().map(|connection| {
            let mut events = 0;
            let closing = connection.close_by.is_some();
            if may_work && !closing && !connection.has_line() && !connection.ended {
                events |= libc::POLLIN;
            }
            if !connection.output.is_empty() {
                events |= libc::POLLOUT;
            }
            // A hang-up is reported whatever is asked for, over and over. Nothing can be done
            // about it before there is time for requests again: poll passes over fd -1.
            let fd = if events == 0 && !closing {
                -1
            } else {
                connection.stream.as_raw_fd()
            };
            libc::pollfd {
                fd,
                events,
                revents: 0,
            }
        }));
        let clients = fds.len();
        fds.extend(watched.iter().map(|fd| libc::pollfd {
            fd: *fd,
            events: libc::POLLIN,
            revents: 0,
        }));
        let wait = if waiting { Duration::ZERO } else { timeout };
        let millis = wait.as_millis().min(1000) as libc::c_int;
        // SAFETY: `fds` is a valid array of `fds.len()` entries for the duration of the call.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, millis) };
        if ready < 0 {
            // interrupted by a signal: the caller looks at its flags and comes back
            return false;
        }
        let watched_ready = fds[clients..].iter().any(|fd| fd.revents != 0);
        now = Instant::now();

        let count = self.connections.len();
        for step in 0..count {
            let index = (self.turn + step) % count;
            let revents = fds[index + 1].revents;
            let connection = &mut self.connections[index];
            if revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                if connection.close_by.is_some() {
                    connection.ended |= revents & (libc::POLLHUP | libc::POLLERR) != 0;
                } else {
                    connection.read();
                }
            }
            if connection.close_by.is_none() {
                if self.spent < BUDGET {
                    if let Some(line) = connection.take_line() {
                        let began = Instant::now();
                        Self::answer(connection, &line, handle);
                        self.spent += began.elapsed();
                        connection.last_request = Instant::now();
                    }
                }
                if !connection.has_line() && connection.input.len() > MAX_LINE {
                    let message = format!("a request line may be {MAX_LINE} bytes at most");
                    connection.close_with(ErrorKind::TooLarge, &message, now);
                }
            }
            connection.flush();
        }
        self.turn = self.turn.wrapping_add(1);

        if fds[0].revents & libc::POLLIN != 0 {
            self.accept(now);
        }
        self.tidy(now);
        watched_ready
    }

    fn answer(connection: &mut Connection, line: &[u8], handle: &mut Handler) {
        if line.iter().all(u8::is_ascii_whitespace) {
            return;
        }
        let (id, result) = match parse_request(line) {
            Err((id, error)) => (Some(id), Err(error)),
            Ok((id, method, params)) => {
                let result = if method == "subscribe" || method == "unsubscribe" {
                    subscription(&mut connection.events, &method, &params)
                } else {
                    // A mistake in a method must cost this request and nothing else: the
                    // daemon has games to look after. What went wrong is in its log.
                    let peer = &connection.peer;
                    let call = std::panic::AssertUnwindSafe(|| handle(peer, &method, params));
                    std::panic::catch_unwind(call).unwrap_or_else(|_| {
                        Err(RpcError::new(
                            ErrorKind::InternalError,
                            "the daemon failed on this request; its log says where",
                        ))
                    })
                };
                (id, result)
            }
        };
        // a request without an id is a notification: carried out, not answered
        if let Some(id) = id {
            connection.queue(&reply(id, result));
        }
    }

    fn accept(&mut self, now: Instant) {
        // a handful per call, so that a flood of connections does not hold the caller up
        for _ in 0..16 {
            let stream = match self.listener.accept() {
                Ok((stream, _)) => stream,
                Err(_) => return,
            };
            let Ok(mut peer) = peer_of(&stream) else {
                continue;
            };
            peer.connection = self.next_connection;
            self.next_connection += 1;
            if stream.set_nonblocking(true).is_err() {
                continue;
            }
            let of_user = self
                .connections
                .iter()
                .filter(|c| c.peer.uid == peer.uid)
                .count();
            let full = self.connections.len() >= MAX_CONNECTIONS
                || (peer.uid != 0 && of_user >= MAX_PER_USER);
            let mut connection = Connection {
                stream,
                peer,
                input: Vec::new(),
                line_began: None,
                output: Vec::new(),
                last_request: now,
                events: BTreeSet::new(),
                ended: false,
                close_by: None,
            };
            if full {
                // said once; whether it arrives is the client's business
                let error = RpcError::new(
                    ErrorKind::TooManyConnections,
                    "too many connections, try again later",
                );
                connection.queue(&reply(Value::Null, Err(error)));
                connection.flush();
                continue;
            }
            self.connections.push(connection);
        }
    }

    /// Close what took too long, asked for nothing for too long, or is done.
    fn tidy(&mut self, now: Instant) {
        for connection in &mut self.connections {
            if connection.close_by.is_some() {
                continue;
            }
            let slow = connection
                .line_began
                .is_some_and(|began| !connection.has_line() && now - began >= LINE_TIMEOUT);
            if slow {
                let message = "the request line was not finished in time";
                connection.close_with(ErrorKind::Timeout, message, now);
                connection.flush();
            } else if connection.events.is_empty()
                && connection.input.is_empty()
                && now.saturating_duration_since(connection.last_request) >= IDLE_TIMEOUT
            {
                connection.ended = true;
            }
        }
        let before = self.connections.len();
        #[cfg(feature = "measure")]
        let closed = &mut self.closed;
        self.connections.retain(|c| {
            let finished = c.finished(now);
            #[cfg(feature = "measure")]
            if finished {
                closed.push(c.peer.connection);
            }
            !finished
        });
        if self.connections.len() != before {
            log::debug(|| format!("socket: {} connection(s) open", self.connections.len()));
        }
    }

    #[cfg(feature = "measure")]
    /// The connections that were closed since the last call, by `Peer::connection`.
    pub fn take_closed(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.closed)
    }

    #[cfg(test)]
    fn connections(&self) -> usize {
        self.connections.len()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Who is at the other end. The kernel recorded it when the client connected; a process
/// cannot claim to be someone else.
fn peer_of(stream: &UnixStream) -> io::Result<Peer> {
    let fd = stream.as_raw_fd();
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `cred` is a valid ucred and `len` holds its size.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    // Before Linux 4.13 the kernel does not tell the groups of the process; then the groups
    // the user database gives the user have to do.
    let groups = peer_groups(fd).unwrap_or_else(|| {
        user::lookup(cred.uid)
            .map(|user| user.groups)
            .unwrap_or_default()
    });
    Ok(Peer {
        uid: cred.uid,
        gid: cred.gid,
        groups,
        connection: 0,
    })
}

fn peer_groups(fd: libc::c_int) -> Option<Vec<u32>> {
    let size = std::mem::size_of::<libc::gid_t>();
    let mut groups = vec![0 as libc::gid_t; 64];
    for _ in 0..3 {
        let mut len = (groups.len() * size) as libc::socklen_t;
        // SAFETY: `groups` has room for `len` bytes; the kernel writes at most that many and
        // sets `len` to what it wrote, or to what it would need.
        let rc = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERGROUPS,
                groups.as_mut_ptr().cast(),
                &mut len,
            )
        };
        if rc == 0 {
            groups.truncate(len as usize / size);
            return Some(groups);
        }
        if io::Error::last_os_error().raw_os_error() != Some(libc::ERANGE) {
            return None;
        }
        groups.resize(len as usize / size, 0);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::io::{BufRead, BufReader};

    fn server(dir: &TempDir) -> (Server, PathBuf) {
        let path = dir.path().join("gamecore.sock");
        (Server::bind(&path).unwrap(), path)
    }

    /// Answers `echo` with its parameters and `fail` with an error.
    fn echo(_: &Peer, method: &str, params: Map<String, Value>) -> Result<Value, RpcError> {
        match method {
            "echo" => Ok(Value::Object(params)),
            "fail" => Err(RpcError::new(ErrorKind::NotFound, "no such thing")),
            other => Err(RpcError::new(
                ErrorKind::MethodNotFound,
                format!("unknown method '{other}'"),
            )),
        }
    }

    fn pump(server: &mut Server, handle: &mut Handler, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            server.serve(Duration::from_millis(5), &[], handle);
        }
    }

    fn connect(path: &Path) -> UnixStream {
        let stream = UnixStream::connect(path).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        stream
    }

    /// The lines the client has received so far.
    fn lines(stream: &UnixStream) -> Vec<Value> {
        let mut reader = BufReader::new(stream);
        let mut found = Vec::new();
        let mut line = String::new();
        while matches!(reader.read_line(&mut line), Ok(count) if count > 0) {
            if line.ends_with('\n') {
                found.push(serde_json::from_str(&line).unwrap());
                line.clear();
            }
        }
        found
    }

    fn ask(server: &mut Server, stream: &mut UnixStream, text: &str) -> Vec<Value> {
        stream.write_all(text.as_bytes()).unwrap();
        pump(server, &mut echo, Duration::from_millis(60));
        lines(stream)
    }

    #[cfg(feature = "measure")]
    #[test]
    fn every_connection_has_its_own_number_and_its_end_is_told() {
        let dir = TempDir::new("socket");
        let (mut server, path) = server(&dir);
        let mut whose = |peer: &Peer, _: &str, _: Map<String, Value>| Ok(json!(peer.connection));
        let request = b"{\"id\":1,\"method\":\"who\"}\n";
        let mut first = connect(&path);
        let mut second = connect(&path);
        first.write_all(request).unwrap();
        second.write_all(request).unwrap();
        pump(&mut server, &mut whose, Duration::from_millis(60));
        let number = |stream: &UnixStream| lines(stream)[0]["result"].as_u64().unwrap();
        let (one, two) = (number(&first), number(&second));
        assert_ne!(one, two);
        assert!(server.take_closed().is_empty());

        // the client goes away, as an interrupted command does
        drop(first);
        pump(&mut server, &mut whose, Duration::from_millis(60));
        assert_eq!(server.take_closed(), [one]);
        assert!(server.take_closed().is_empty());
        // a new connection never gets a number that was given before
        let mut third = connect(&path);
        third.write_all(request).unwrap();
        pump(&mut server, &mut whose, Duration::from_millis(60));
        let three = number(&third);
        assert!(three != one && three != two);
        drop(second);
        pump(&mut server, &mut whose, Duration::from_millis(60));
        assert_eq!(server.take_closed(), [two]);
    }

    #[test]
    fn a_request_is_answered_with_its_id_and_a_notification_is_not() {
        let dir = TempDir::new("socket");
        let (mut server, path) = server(&dir);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o666);
        let mut client = connect(&path);

        let request = "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"echo\",\"params\":{\"a\":1}}\n";
        let answers = ask(&mut server, &mut client, request);
        assert_eq!(answers, [json!({"jsonrpc":"2.0","id":7,"result":{"a":1}})]);
        // a string as id, no params, no jsonrpc member, an empty line before
        let answers = ask(
            &mut server,
            &mut client,
            "\n{\"id\":\"x\",\"method\":\"echo\"}\n",
        );
        assert_eq!(answers, [json!({"jsonrpc":"2.0","id":"x","result":{}})]);
        // an error names code, word and message
        let answers = ask(&mut server, &mut client, "{\"id\":1,\"method\":\"fail\"}\n");
        assert_eq!(
            answers[0]["error"],
            json!({"code":4,"message":"no such thing","data":{"name":"not_found"}})
        );
        // no id: carried out, never answered
        assert!(ask(&mut server, &mut client, "{\"method\":\"echo\"}\n").is_empty());
        // several requests at once are answered in their order
        let three = "{\"id\":1,\"method\":\"echo\"}\n{\"id\":2,\"method\":\"nope\"}\n{\"id\":3,\"method\":\"echo\"}\n";
        let answers = ask(&mut server, &mut client, three);
        let ids: Vec<_> = answers.iter().map(|a| a["id"].clone()).collect();
        assert_eq!(ids, [json!(1), json!(2), json!(3)]);
        assert_eq!(answers[1]["error"]["data"]["name"], "method_not_found");
    }

    #[test]
    fn rubbish_is_answered_with_an_error_and_the_connection_stays_open() {
        let dir = TempDir::new("socket");
        let (mut server, path) = server(&dir);
        let mut client = connect(&path);
        for (line, name) in [
            ("this is not json", "parse_error"),
            ("{\"id\":1,\"method\":", "parse_error"),
            ("[{\"id\":1,\"method\":\"echo\"}]", "invalid_request"),
            ("42", "invalid_request"),
            ("{\"id\":1}", "invalid_request"),
            ("{\"id\":1,\"method\":7}", "invalid_request"),
            ("{\"id\":[1],\"method\":\"echo\"}", "invalid_request"),
            (
                "{\"id\":1,\"method\":\"echo\",\"jsonrpc\":\"1.0\"}",
                "invalid_request",
            ),
            (
                "{\"id\":1,\"method\":\"echo\",\"extra\":1}",
                "invalid_request",
            ),
            (
                "{\"id\":1,\"method\":\"echo\",\"params\":[1]}",
                "invalid_params",
            ),
            (
                "{\"id\":1,\"method\":\"echo\",\"params\":\"x\"}",
                "invalid_params",
            ),
        ] {
            let answers = ask(&mut server, &mut client, &format!("{line}\n"));
            assert_eq!(answers.len(), 1, "{line}");
            assert_eq!(answers[0]["error"]["data"]["name"], name, "{line}");
        }
        // bytes that are no text at all, and deep nesting
        client.write_all(&[0xff, 0x00, 0xfe, b'\n']).unwrap();
        client.write_all("[".repeat(5000).as_bytes()).unwrap();
        client.write_all(b"\n").unwrap();
        pump(&mut server, &mut echo, Duration::from_millis(60));
        let answers = lines(&client);
        assert_eq!(answers.len(), 2);
        assert!(answers
            .iter()
            .all(|a| a["error"]["code"] == -32700 && a["id"].is_null()));
        // and it still works
        let answers = ask(&mut server, &mut client, "{\"id\":9,\"method\":\"echo\"}\n");
        assert_eq!(answers[0]["id"], 9);
        assert_eq!(server.connections(), 1);
    }

    #[test]
    fn a_line_that_is_too_long_or_too_slow_closes_the_connection() {
        let dir = TempDir::new("socket");
        let (mut server, path) = server(&dir);

        let mut long = connect(&path);
        // the socket takes less than the limit at once, so the client writes while the
        // server reads; what it cannot get rid of any more fails, which is fine
        let writer = std::thread::spawn(move || {
            let _ = long.write_all(&vec![b'x'; MAX_LINE + 20_000]);
            long
        });
        pump(&mut server, &mut echo, Duration::from_millis(200));
        let long = writer.join().unwrap();
        let answers = lines(&long);
        assert_eq!(answers[0]["error"]["data"]["name"], "too_large");
        assert_eq!(server.connections(), 0, "closed once the reason is out");

        // a line of exactly the limit is fine
        let mut exact = connect(&path);
        let head = "{\"id\":1,\"method\":\"echo\",\"params\":{\"a\":\"";
        let tail = "\"}}\n";
        let fill = "y".repeat(MAX_LINE - head.len() - tail.len());
        let request = format!("{head}{fill}{tail}");
        assert_eq!(request.len(), MAX_LINE);
        let writer = std::thread::spawn(move || {
            exact.write_all(request.as_bytes()).unwrap();
            exact
        });
        pump(&mut server, &mut echo, Duration::from_millis(200));
        let exact = writer.join().unwrap();
        let mut reader = BufReader::new(&exact);
        let mut answer = String::new();
        // the answer is as long as the request: collect it while the server sends
        let end = Instant::now() + Duration::from_secs(5);
        while !answer.ends_with('\n') && Instant::now() < end {
            let _ = reader.read_line(&mut answer);
            pump(&mut server, &mut echo, Duration::from_millis(10));
        }
        let answer: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(answer["result"]["a"].as_str().unwrap().len(), fill.len());

        // a line that is begun and not finished
        let mut slow = connect(&path);
        slow.write_all(b"{\"id\":1,").unwrap();
        pump(
            &mut server,
            &mut echo,
            LINE_TIMEOUT + Duration::from_millis(150),
        );
        let answers = lines(&slow);
        assert_eq!(answers[0]["error"]["data"]["name"], "timeout");
        drop(exact);
        pump(&mut server, &mut echo, Duration::from_millis(30));
        assert_eq!(server.connections(), 0);
    }

    #[test]
    fn a_client_that_never_reads_is_dropped_and_holds_nobody_up() {
        let dir = TempDir::new("socket");
        let (mut server, path) = server(&dir);
        let mut deaf = connect(&path);
        let mut fine = connect(&path);
        deaf.write_all(b"{\"id\":1,\"method\":\"subscribe\"}\n")
            .unwrap();
        fine.write_all(
            b"{\"id\":1,\"method\":\"subscribe\",\"params\":{\"events\":[\"game_ended\"]}}\n",
        )
        .unwrap();
        pump(&mut server, &mut echo, Duration::from_millis(60));
        assert!(server.has_subscribers());
        assert_eq!(
            lines(&fine)[0]["result"]["subscribed"],
            json!(["game_ended"])
        );

        // far more than the socket buffer and the limit hold; publishing never waits
        let big = "z".repeat(64 * 1024);
        let began = Instant::now();
        for _ in 0..100 {
            server.publish("game_started", json!({ "fill": big }));
            server.serve(Duration::ZERO, &[], &mut echo);
        }
        assert!(
            began.elapsed() < Duration::from_secs(3),
            "{:?}",
            began.elapsed()
        );
        assert_eq!(server.connections(), 1, "the deaf client is gone");

        // the other one did not subscribe to that event and gets the one it wants
        server.publish("game_ended", json!({"key": "1"}));
        let events = lines(&fine);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["method"], "event");
        assert_eq!(
            events[0]["params"],
            json!({"event":"game_ended","data":{"key":"1"}})
        );
        assert!(events[0].get("id").is_none());
        let answers = ask(
            &mut server,
            &mut fine,
            "{\"id\":2,\"method\":\"unsubscribe\"}\n",
        );
        assert_eq!(answers[0]["result"]["subscribed"], json!([]));
        assert!(!server.has_subscribers());
        server.publish("game_ended", json!({}));
        assert!(lines(&fine).is_empty());
        let answers = ask(
            &mut server,
            &mut fine,
            "{\"id\":3,\"method\":\"subscribe\",\"params\":{\"events\":[\"nope\"]}}\n",
        );
        assert_eq!(answers[0]["error"]["data"]["name"], "invalid_params");
    }

    #[test]
    fn the_number_of_connections_is_limited() {
        let dir = TempDir::new("socket");
        let (mut server, path) = server(&dir);
        let clients: Vec<UnixStream> = (0..MAX_CONNECTIONS + 6).map(|_| connect(&path)).collect();
        pump(&mut server, &mut echo, Duration::from_millis(100));
        // SAFETY: geteuid has no preconditions.
        let root = unsafe { libc::geteuid() } == 0;
        let limit = if root { MAX_CONNECTIONS } else { MAX_PER_USER };
        assert_eq!(server.connections(), limit);
        let refused: Vec<Value> = clients.iter().flat_map(lines).collect();
        assert_eq!(refused.len(), clients.len() - limit);
        assert!(refused
            .iter()
            .all(|r| r["error"]["data"]["name"] == "too_many_connections" && r["id"].is_null()));
        // a place that is given up can be taken again
        drop(clients);
        pump(&mut server, &mut echo, Duration::from_millis(60));
        assert_eq!(server.connections(), 0);
        let mut client = connect(&path);
        assert_eq!(
            ask(&mut server, &mut client, "{\"id\":1,\"method\":\"echo\"}\n").len(),
            1
        );
    }

    #[test]
    fn requests_get_a_share_of_the_time_and_no_more() {
        let dir = TempDir::new("socket");
        let (mut server, path) = server(&dir);
        let mut clients: Vec<UnixStream> = (0..5).map(|_| connect(&path)).collect();
        for client in &mut clients {
            client
                .write_all(b"{\"id\":1,\"method\":\"slow\"}\n")
                .unwrap();
        }
        let mut slow = |_: &Peer, _: &str, _: Map<String, Value>| {
            std::thread::sleep(Duration::from_millis(120));
            Ok(Value::Null)
        };
        // one window: after two requests the time for requests is used up
        let began = Instant::now();
        while began.elapsed() < Duration::from_millis(700) {
            let call = Instant::now();
            server.serve(Duration::from_millis(5), &[], &mut slow);
            assert!(
                call.elapsed() < Duration::from_millis(400),
                "one request at most per call"
            );
        }
        let answered = clients.iter().map(|c| lines(c).len()).sum::<usize>();
        assert_eq!(answered, 2, "two requests of 120 ms fill 200 ms");
        // nobody is refused: the others follow in the next windows
        let mut total = answered;
        let end = Instant::now() + Duration::from_secs(5);
        while total < 5 && Instant::now() < end {
            server.serve(Duration::from_millis(5), &[], &mut slow);
            total += clients.iter().map(|c| lines(c).len()).sum::<usize>();
        }
        assert_eq!(total, 5);
    }

    #[test]
    fn a_method_that_panics_costs_its_request_and_nothing_else() {
        let dir = TempDir::new("socket");
        let (mut server, path) = server(&dir);
        let mut client = connect(&path);
        let mut faulty = |_: &Peer, method: &str, _: Map<String, Value>| {
            assert!(
                method != "boom",
                "a mistake in a method (this panic belongs to the test)"
            );
            Ok(json!("fine"))
        };
        client
            .write_all(b"{\"id\":1,\"method\":\"boom\"}\n{\"id\":2,\"method\":\"ok\"}\n")
            .unwrap();
        pump(&mut server, &mut faulty, Duration::from_millis(60));
        let answers = lines(&client);
        assert_eq!(answers[0]["error"]["data"]["name"], "internal_error");
        assert_eq!(answers[0]["error"]["code"], -32603);
        assert_eq!(answers[1]["result"], "fine");
    }

    #[test]
    fn a_client_that_hangs_up_right_after_asking_does_no_harm() {
        let dir = TempDir::new("socket");
        let (mut server, path) = server(&dir);
        let mut client = connect(&path);
        client
            .write_all(b"{\"id\":1,\"method\":\"echo\"}\n{\"id\":2,")
            .unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        pump(&mut server, &mut echo, Duration::from_millis(60));
        // the complete request is answered, the rest is dropped with the connection
        assert_eq!(lines(&client).len(), 1);
        assert_eq!(server.connections(), 0);
        let gone = connect(&path);
        drop(gone);
        pump(&mut server, &mut echo, Duration::from_millis(30));
        assert_eq!(server.connections(), 0);
        // the socket file goes with the server
        drop(server);
        assert!(!path.exists());
    }

    /// Rounds of `serve` in `time`; each waits up to 20 ms where there is nothing to do.
    fn rounds(server: &mut Server, handle: &mut Handler, time: Duration) -> usize {
        let end = Instant::now() + time;
        let mut rounds = 0;
        while Instant::now() < end {
            server.serve(Duration::from_millis(20), &[], handle);
            rounds += 1;
        }
        rounds
    }

    #[test]
    fn a_connection_that_waits_to_be_closed_is_waited_for_without_a_busy_loop() {
        let dir = TempDir::new("socket");
        let (mut server, path) = server(&dir);
        let mut client = connect(&path);
        // more than the socket holds, and the client does not read
        let mut big = |_: &Peer, _: &str, _: Map<String, Value>| Ok(json!("x".repeat(1 << 21)));
        client
            .write_all(b"{\"id\":1,\"method\":\"big\"}\n")
            .unwrap();
        pump(&mut server, &mut big, Duration::from_millis(30));
        client
            .set_write_timeout(Some(Duration::from_millis(5)))
            .unwrap();
        // a line that is too long, and more after it that is never read
        let junk = vec![b'x'; 64 * 1024];
        for _ in 0..64 {
            let _ = client.write(&junk);
            server.serve(Duration::from_millis(1), &[], &mut big);
        }
        assert!(server.connections[0].close_by.is_some());
        let rounds = rounds(&mut server, &mut big, Duration::from_millis(200));
        assert!(rounds < 50, "{rounds} rounds");
    }

    #[test]
    fn a_client_that_hung_up_waits_for_its_turn_without_a_busy_loop() {
        let dir = TempDir::new("socket");
        let (mut server, path) = server(&dir);
        let mut client = connect(&path);
        client
            .write_all(b"{\"id\":1,\"method\":\"echo\"}\n{\"id\":2,\"method\":\"echo\"}\n")
            .unwrap();
        server.serve(Duration::from_millis(20), &[], &mut echo);
        server.serve(Duration::from_millis(20), &[], &mut echo);
        assert!(server.connections[0].has_line());
        drop(client);
        // the time for requests is used up
        server.window = Instant::now();
        server.spent = BUDGET;
        let rounds = rounds(&mut server, &mut echo, Duration::from_millis(200));
        assert!(rounds < 50, "{rounds} rounds");
        assert_eq!(server.connections(), 1);
    }

    #[test]
    fn the_kernel_tells_who_connected() {
        let dir = TempDir::new("socket");
        let (_server, path) = server(&dir);
        let client = connect(&path);
        let peer = peer_of(&client).unwrap();
        // SAFETY: both have no preconditions.
        let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        assert_eq!((peer.uid, peer.gid), (uid, gid));
        let mut own = vec![0 as libc::gid_t; 1024];
        // SAFETY: `own` has room for 1024 entries.
        let count = unsafe { libc::getgroups(own.len() as libc::c_int, own.as_mut_ptr()) };
        own.truncate(count.max(0) as usize);
        let sorted = |mut groups: Vec<u32>| {
            groups.sort_unstable();
            groups.dedup();
            groups
        };
        assert_eq!(sorted(peer.groups), sorted(own));
    }

    #[test]
    fn root_the_daemons_user_and_the_administrators_group_may_write() {
        let peer = |uid, gid, groups: &[u32]| Peer {
            uid,
            gid,
            groups: groups.to_vec(),
            connection: 0,
        };
        const WHEEL: Option<u32> = Some(1);
        // root, whatever its groups
        assert!(peer(0, 0, &[]).may_write(0, WHEEL));
        assert!(peer(0, 0, &[]).may_write(0, None));
        // a member of wheel: as a supplementary or as the primary group
        assert!(peer(1000, 100, &[100, 1, 27]).may_write(0, WHEEL));
        assert!(peer(1000, 1, &[]).may_write(0, WHEEL));
        // anyone else
        assert!(!peer(1001, 100, &[100, 27]).may_write(0, WHEEL));
        assert!(!peer(1001, 100, &[]).may_write(0, WHEEL));
        // a system without the group: only root
        assert!(!peer(1000, 100, &[100, 1]).may_write(0, None));
        // a group 0 that is not root's uid gives nothing
        assert!(!peer(1000, 0, &[0]).may_write(0, WHEEL));
        // a daemon someone runs for themselves obeys them, and not their neighbour
        assert!(peer(1000, 100, &[]).may_write(1000, WHEEL));
        assert!(!peer(1001, 100, &[]).may_write(1000, WHEEL));
    }
}
