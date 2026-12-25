//! An app that runs as a program of its own, so that a test sees what an operator sees: its
//! output, its exit code and its port.
//!
//! The program is the test file itself, started again. Rust's test harness then runs the tests
//! whose names contain one of the words after the program's name, and without a word it runs all
//! of them, in the order of their names. So a test file has one test that comes first, whose name
//! contains every command, and which calls [`be_the_program`].
#![allow(
    dead_code,
    unreachable_pub,
    reason = "each test program uses a different part"
)]

use std::io::{BufRead, BufReader, Read};
use std::net::SocketAddr;
use std::process::{Child, Command, ExitCode, Stdio, Termination};
use std::thread::JoinHandle;
use std::time::Duration;

use dayzero::App;
use serde_json::Value;
use tempfile::TempDir;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::time::{sleep, timeout};

/// Names the app that the started program is.
const APP: &str = "DAYZERO_TEST_APP";
/// The output before this line is the test harness.
const BEGIN: &str = "the program starts here";
/// Longer than anything here takes, also on a busy machine.
const LIMIT: Duration = Duration::from_secs(40);

/// Run the app that the test asked for, and end like a `main` that returns `app.run()`. In the
/// tests themselves this does nothing.
pub fn be_the_program(app: impl Fn(&str) -> App) {
    let Ok(name) = std::env::var(APP) else {
        return;
    };
    println!("\n{BEGIN}");
    // Prints the error as Rust does at the end of `main`.
    let code = app(&name).run().report();
    std::process::exit(i32::from(code != ExitCode::SUCCESS));
}

/// The folder and the variables that a program starts with. Several copies can share them.
pub struct Setup {
    app: String,
    pub folder: TempDir,
    variables: Vec<(String, String)>,
}

impl Setup {
    /// A developer's machine, with any free port.
    pub fn new(app: &str) -> Self {
        let setup = Self {
            app: app.to_owned(),
            folder: tempfile::tempdir().unwrap(),
            variables: Vec::new(),
        };
        setup
            .var("NOTES_ENV", "development")
            .var("NOTES_SERVER_HOST", "127.0.0.1")
            .var("NOTES_SERVER_PORT", "0")
    }

    /// Set a variable. The last value counts.
    pub fn var(mut self, name: &str, value: impl ToString) -> Self {
        self.variables.push((name.to_owned(), value.to_string()));
        self
    }

    /// Write a file into `config/`.
    pub fn file(self, name: &str, text: &str) -> Self {
        let config = self.folder.path().join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join(name), text).unwrap();
        self
    }

    /// Start a copy with these words after its name.
    pub fn start(&self, words: &[&str]) -> Program {
        let mut command = Command::new(std::env::current_exe().unwrap());
        for outside in ["DATABASE_URL", "REDIS_URL", "PORT", "RUST_LOG"] {
            command.env_remove(outside);
        }
        let mut child = command
            .args(words)
            .current_dir(self.folder.path())
            .env("RUST_TEST_THREADS", "1")
            .env("RUST_TEST_NOCAPTURE", "1")
            .env("NO_COLOR", "1")
            .env(APP, &self.app)
            .envs(self.variables.iter().cloned())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (send, lines) = unbounded_channel();
        let out = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            let lines = out.lines().map_while(Result::ok);
            for line in lines.skip_while(|line| line != BEGIN).skip(1) {
                let _ = send.send(line);
            }
        });
        let mut err = child.stderr.take().unwrap();
        let err = std::thread::spawn(move || {
            let mut text = String::new();
            err.read_to_string(&mut text).unwrap();
            text
        });
        Program {
            child,
            lines,
            seen: Vec::new(),
            out: String::new(),
            err: Some(err),
        }
    }

    /// Start it and wait until it ends by itself.
    pub async fn run(&self, words: &[&str]) -> Ended {
        self.start(words).ended().await
    }
}

/// A program that runs. It is killed when this is dropped.
pub struct Program {
    child: Child,
    lines: UnboundedReceiver<String>,
    /// Lines that were read while waiting for another one.
    seen: Vec<String>,
    /// All that was read.
    out: String,
    err: Option<JoinHandle<String>>,
}

/// How a program ended.
#[derive(Debug)]
pub struct Ended {
    /// 0 if all went well.
    pub code: Option<i32>,
    pub out: String,
    pub err: String,
}

impl Program {
    async fn next_line(&mut self) -> Option<String> {
        let line = timeout(LIMIT, self.lines.recv()).await;
        let line = line.unwrap_or_else(|_| panic!("nothing more after:\n{}", self.out))?;
        self.out.push_str(&line);
        self.out.push('\n');
        Some(line)
    }

    /// The first line that contains `text` and that no earlier call has returned. Waits for it if
    /// need be.
    pub async fn line(&mut self, text: &str) -> String {
        if let Some(at) = self.seen.iter().position(|line| line.contains(text)) {
            return self.seen.remove(at);
        }
        loop {
            match self.next_line().await {
                Some(line) if line.contains(text) => return line,
                Some(line) => self.seen.push(line),
                None => {
                    let ended = self.end().await;
                    panic!("ended without `{text}`: {ended:?}");
                }
            }
        }
    }

    /// The address in the line that says it is ready.
    pub async fn address(&mut self) -> SocketAddr {
        let line = self.line("ready").await;
        let address = match serde_json::from_str::<Value>(&line) {
            Ok(json) => json["address"].as_str().unwrap().to_owned(),
            Err(_) => {
                let (_, rest) = line.split_once("address=").unwrap();
                let word = rest.split(' ').next().unwrap();
                word.trim_matches('"').to_owned()
            }
        };
        address.parse().unwrap()
    }

    /// Send a signal, such as `TERM`.
    pub fn signal(&self, name: &str) {
        let process = self.child.id().to_string();
        let sent = Command::new("kill")
            .args([&format!("-{name}"), &process])
            .status();
        assert!(sent.unwrap().success());
    }

    /// Kill it without a warning, as a machine that fails does.
    pub fn kill(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }

    /// Wait until it ends by itself.
    pub async fn ended(mut self) -> Ended {
        self.end().await
    }

    /// Tell it to stop, and wait until it has.
    pub async fn stopped(self) -> Ended {
        self.signal("TERM");
        self.ended().await
    }

    async fn end(&mut self) -> Ended {
        while self.next_line().await.is_some() {}
        let exited = async {
            loop {
                match self.child.try_wait().unwrap() {
                    Some(status) => return status,
                    None => sleep(Duration::from_millis(5)).await,
                }
            }
        };
        let status = timeout(LIMIT, exited).await.expect("it did not end");
        let err = self.err.take().map(|err| err.join().unwrap());
        Ended {
            code: status.code(),
            out: std::mem::take(&mut self.out),
            err: err.unwrap_or_default(),
        }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
