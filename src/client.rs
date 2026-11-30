//! `gamecore call`: one request to the running daemon through its socket (docs/protocol.md).

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use serde_json::{json, Value};

/// How long the daemon may take to answer. It answers at once or within its time for
/// requests; a daemon that hangs must not hang the command line with it.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

/// Exit status when the daemon cannot be reached.
const NOT_RUNNING: u8 = 2;

/// Send `method` with `params` and print the result as JSON. With `follow` the connection
/// stays open afterwards and every event is printed as one line, until the daemon goes away
/// or the command is interrupted.
pub fn call(socket: &Path, method: &str, params: Value, follow: bool) -> Result<ExitCode, String> {
    let mut stream = match UnixStream::connect(socket) {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!(
                "gamecore: no daemon at {} ({error}) - is the gamecore service running?",
                socket.display()
            );
            return Ok(ExitCode::from(NOT_RUNNING));
        }
    };
    let timeouts = stream
        .set_read_timeout(Some(ANSWER_TIMEOUT))
        .and_then(|()| stream.set_write_timeout(Some(ANSWER_TIMEOUT)));
    timeouts.map_err(|error| format!("{}: {error}", socket.display()))?;

    let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    stream
        .write_all(format!("{request}\n").as_bytes())
        .map_err(|error| format!("cannot send the request: {error}"))?;

    let mut reader = BufReader::new(stream);
    let mut answered = false;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) if answered => return Ok(ExitCode::SUCCESS),
            Ok(0) => return Err("the daemon closed the connection without an answer".to_string()),
            Ok(_) => {}
            Err(error) => return Err(format!("no answer from the daemon: {error}")),
        }
        let message: Value = serde_json::from_str(&line)
            .map_err(|error| format!("the daemon sent what is not JSON: {error}"))?;
        if message.get("method").is_some() {
            // an event: one line each, so that a script can read them as they come
            println!("{}", message["params"]);
            continue;
        }
        if let Some(error) = message.get("error") {
            return Err(format!(
                "{} ({}, code {})",
                error["message"].as_str().unwrap_or("error"),
                error["data"]["name"].as_str().unwrap_or("unknown"),
                error["code"]
            ));
        }
        let result = serde_json::to_string_pretty(&message["result"]).unwrap_or_default();
        println!("{result}");
        if !follow {
            return Ok(ExitCode::SUCCESS);
        }
        answered = true;
        // from here on the daemon speaks when something happens, however long that takes
        reader
            .get_ref()
            .set_read_timeout(None)
            .map_err(|error| error.to_string())?;
    }
}

#[cfg(feature = "measure")]
/// A connection that stays open for several requests, as `gamecore measure` needs: what the
/// daemon does for a connection (a temporary override) ends when it closes.
pub struct Session {
    reader: BufReader<UnixStream>,
    next_id: u64,
}

#[cfg(feature = "measure")]
/// Why a request of a `Session` failed.
#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    /// The daemon answered with an error: its name (`error.data.name`) and message.
    Refused { name: String, message: String },
    /// The connection is gone or the daemon does not answer: stopped, restarted or hung.
    Gone(String),
}

#[cfg(feature = "measure")]
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Refused { name, message } => write!(f, "{message} ({name})"),
            Failure::Gone(why) => write!(f, "{why}"),
        }
    }
}

#[cfg(feature = "measure")]
impl Session {
    pub fn connect(socket: &Path) -> Result<Session, String> {
        let stream = UnixStream::connect(socket).map_err(|error| {
            format!(
                "no daemon at {} ({error}) - is the gamecore service running?",
                socket.display()
            )
        })?;
        stream
            .set_read_timeout(Some(ANSWER_TIMEOUT))
            .and_then(|()| stream.set_write_timeout(Some(ANSWER_TIMEOUT)))
            .map_err(|error| format!("{}: {error}", socket.display()))?;
        Ok(Session {
            reader: BufReader::new(stream),
            next_id: 1,
        })
    }

    /// Send one request and wait for its answer; events are passed over.
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, Failure> {
        let id = self.next_id;
        self.next_id += 1;
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.reader
            .get_mut()
            .write_all(format!("{request}\n").as_bytes())
            .map_err(|error| Failure::Gone(format!("the daemon went away ({error})")))?;
        loop {
            let mut line = String::new();
            match self.reader.read_line(&mut line) {
                Ok(0) => return Err(Failure::Gone("the daemon closed the connection".into())),
                Ok(_) => {}
                Err(error) => {
                    return Err(Failure::Gone(format!(
                        "no answer from the daemon ({error})"
                    )))
                }
            }
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                return Err(Failure::Gone("the daemon sent what is not JSON".into()));
            };
            if message.get("id") != Some(&json!(id)) {
                continue;
            }
            if let Some(error) = message.get("error") {
                return Err(Failure::Refused {
                    name: error["data"]["name"]
                        .as_str()
                        .unwrap_or("error")
                        .to_string(),
                    message: error["message"].as_str().unwrap_or("").to_string(),
                });
            }
            return Ok(message["result"].clone());
        }
    }
}
