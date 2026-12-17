//! Opt-in helper for suites driving the private control socket.
use crate::common::{DEFAULT, Twin, Workspace};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    time::Duration,
};

pub struct Client {
    pub twin: Twin,
    pub(crate) socket: PathBuf,
    pub scope: Value,
}

impl Client {
    pub fn launch(database: Option<&Path>, scope: Value) -> Self {
        let root = Workspace::clean();
        let mut cmd = root.command(&["--control", "private"]);
        if let Some(db) = database {
            cmd.arg("--database").arg(db);
        }
        let dir = root.0.path().to_owned();
        let twin = Twin::start_process(root, &mut cmd, Some(DEFAULT));
        let socket = dir.join(twin.startup["control"].as_str().unwrap());
        assert_eq!(
            fs::metadata(socket.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(twin.get("/ping").status, 401);
        Self {
            twin,
            socket,
            scope,
        }
    }

    pub fn start(database: Option<&Path>, scope: Value) -> Self {
        let client = Self::launch(database, scope);
        let ready = client.ok(json!({"op":"initialize","revision":"synthetic-1"}));
        assert_eq!(ready["baseUrl"], client.twin.startup["baseUrl"]);
        if client.scope["account"] == "synthetic" && client.scope["mode"] == "test" {
            assert_eq!(ready["fingerprint"], DEFAULT);
        }
        assert_eq!(client.twin.get("/ping").status, 200);
        client
    }

    pub fn send(&self, envelope: Value) -> Value {
        exchange(&self.socket, envelope)
    }

    pub fn call(&self, command: Value) -> Value {
        self.send(json!({"scope":self.scope,"command":command}))
    }

    pub fn ok(&self, command: Value) -> Value {
        let result = self.call(command);
        assert!(result.get("error").is_none(), "{result}");
        result
    }

    pub fn inspect(&self) -> Value {
        self.ok(json!({"op":"inspect"}))
    }
}

pub fn exchange(socket: &Path, envelope: Value) -> Value {
    let mut stream = UnixStream::connect(socket).unwrap();
    let timeout = Some(Duration::from_secs(3));
    stream.set_read_timeout(timeout).unwrap();
    stream.set_write_timeout(timeout).unwrap();
    writeln!(stream, "{envelope}").unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}
