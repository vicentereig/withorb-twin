//! Shared process and literal-loopback client for integration tests.
use anyhow::{Context, Result, ensure};
use http_body_util::{BodyExt, Full};
use hyper::{HeaderMap, Request, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    net::Ipv4Addr,
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};
use tempfile::TempDir;
use wait_timeout::ChildExt;

pub const KEY: &str = "twin-synthetic-test";
pub const DEFAULT: &str = "8ac7d6874b8dcb681b62ee225aaed5cf4112d06fbfc81eb404c765bf66b4ca92";
const START_LIMIT: Duration = Duration::from_secs(5);

pub fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dst = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &dst);
        } else {
            fs::copy(entry.path(), dst).unwrap();
        }
    }
}

pub struct Workspace(pub TempDir);

impl Workspace {
    pub fn clean() -> Self {
        let root = tempfile::tempdir().unwrap();
        for dir in ["sources", "fixtures"] {
            copy_tree(Path::new(dir), &root.path().join(dir));
        }
        Self(root)
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_orb-twin"));
        command.current_dir(self.0.path()).args(args).env_clear();
        command
    }
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn(cmd: &mut Command) -> Process {
    Process(
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    )
}

pub fn rejected(cmd: &mut Command, expected: &str) {
    let mut child = spawn(cmd);
    let status = child
        .0
        .wait_timeout(START_LIMIT)
        .unwrap()
        .expect("startup hung");
    let mut stdout = String::new();
    let mut stderr = String::new();
    child
        .0
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .unwrap();
    child
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert_eq!(status.code(), Some(1), "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    let diag: Value = serde_json::from_str(&stderr).expect(&stderr);
    assert_eq!(diag["ready"], false);
    assert!(diag["error"].as_str().unwrap().contains(expected), "{diag}");
}

pub struct Twin {
    _process: Process,
    pub startup: Value,
    _workspace: Workspace,
}

impl Twin {
    pub fn start() -> Self {
        let root = Workspace::clean();
        let mut cmd = root.command(&[]);
        Self::launch(root, &mut cmd, Some(DEFAULT))
    }

    pub fn launch(root: Workspace, cmd: &mut Command, expected: Option<&str>) -> Self {
        let twin = Self::start_process(root, cmd, expected);
        let ok = twin.get("/ping");
        assert_eq!(ok.status, 200);
        assert!(ok.body["response"].is_string());
        assert_eq!(
            twin.call(
                "/ping",
                Options {
                    key: Some("wrong"),
                    ..Options::default()
                }
            )
            .status,
            401
        );
        twin
    }

    pub fn start_process(root: Workspace, cmd: &mut Command, expected: Option<&str>) -> Self {
        let mut child = spawn(cmd);
        let mut stdout = BufReader::new(child.0.stdout.take().unwrap());
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut line = String::new();
            stdout.read_line(&mut line).unwrap();
            let _ = tx.send(line);
        });
        let line = rx
            .recv_timeout(START_LIMIT)
            .expect("no readiness within 5 seconds");
        if line.is_empty() {
            let mut err = String::new();
            child
                .0
                .stderr
                .take()
                .unwrap()
                .read_to_string(&mut err)
                .unwrap();
            panic!("startup failed: {err}");
        }
        let startup: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(startup["ready"], true);
        assert_eq!(startup["version"], env!("CARGO_PKG_VERSION"));
        if let Some(expected) = expected {
            assert_eq!(startup["fingerprint"], expected);
        }
        Self {
            _process: child,
            startup,
            _workspace: root,
        }
    }

    #[allow(dead_code)]
    pub(crate) fn terminate(&mut self) {
        let child = &mut self._process.0;
        assert!(
            Command::new("kill")
                .args(["-TERM", &child.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            child
                .wait_timeout(START_LIMIT)
                .unwrap()
                .expect("shutdown hung")
                .success()
        );
    }

    pub fn call(&self, path: &str, options: Options<'_>) -> Reply {
        request(self.startup["baseUrl"].as_str().unwrap(), path, options).unwrap()
    }

    pub fn get(&self, path: &str) -> Reply {
        self.call(path, Options::default())
    }
}

pub struct Options<'a> {
    pub method: &'a str,
    pub key: Option<&'a str>,
    pub headers: &'a [(&'a str, &'a str)],
    pub body: Option<Value>,
}

impl Default for Options<'_> {
    fn default() -> Self {
        Self {
            method: "GET",
            key: Some(KEY),
            headers: &[],
            body: None,
        }
    }
}

#[derive(Debug)]
pub struct Reply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Value,
}

pub fn request(base: &str, path: &str, opts: Options<'_>) -> Result<Reply> {
    let (status, headers, bytes) = request_bytes(base, path, opts)?;
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok(Reply {
        status,
        headers,
        body,
    })
}

pub fn request_bytes(base: &str, path: &str, opts: Options<'_>) -> Result<(u16, HeaderMap, Bytes)> {
    const DENIED: &str = "Offline destination rejected";
    let raw = base
        .strip_prefix("http://127.0.0.1:")
        .and_then(|s| s.strip_suffix("/v1"))
        .context(DENIED)?;
    let port: u16 = raw.parse().context(DENIED)?;
    ensure!(
        port != 0 && raw == port.to_string() && path.starts_with('/') && !path.starts_with("//"),
        DENIED
    );

    let mut builder = Request::builder()
        .method(opts.method)
        .uri(format!("/v1{path}"))
        .header("Host", format!("127.0.0.1:{port}"))
        .header("Accept", "application/json");
    if let Some(key) = opts.key {
        builder = builder.header("Authorization", format!("Bearer {key}"));
    }
    for (name, value) in opts.headers {
        builder = builder.header(*name, *value);
    }
    let body = if let Some(body) = opts.body {
        builder = builder.header("Content-Type", "application/json");
        serde_json::to_vec(&body)?
    } else {
        Vec::new()
    };
    let request = builder.body(Full::new(Bytes::from(body)))?;

    // No resolver, proxy, redirects or user-controlled transport address.
    let send = async {
        let socket = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
        let (mut client, connection) = http1::handshake(TokioIo::new(socket)).await?;
        tokio::spawn(connection);
        let (parts, body) = client.send_request(request).await?.into_parts();
        let bytes = body.collect().await?.to_bytes();
        Ok((parts.status.as_u16(), parts.headers, bytes))
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async { tokio::time::timeout(Duration::from_secs(3), send).await? })
}
