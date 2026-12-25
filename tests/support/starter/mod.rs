//! Runs the starter app as a program: copies of it that share a database, a queue and files, each
//! on a port of its own.

pub mod calls;
pub mod held_picture;

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use redis::Commands;
use tempfile::TempDir;
use tokio::time::{sleep, timeout};

use crate::common::{available, redis_url, unique};
use crate::database::TestDb;

/// Longer than anything here takes, also on a busy machine. Only reached when a test fails.
pub const LIMIT: Duration = Duration::from_secs(90);

/// Tells this program which app to run, instead of its tests.
const APP: &str = "DAYZERO_TEST_STARTER";

/// The web framework and the ORM of one variant of the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Variant {
    pub framework: &'static str,
    pub orm: &'static str,
}

impl Variant {
    pub const ALL: [Self; 4] = [
        Self::new("Axum", "seaorm"),
        Self::new("Actix", "seaorm"),
        Self::new("Axum", "toasty"),
        Self::new("Actix", "toasty"),
    ];

    const fn new(framework: &'static str, orm: &'static str) -> Self {
        Self { framework, orm }
    }

    /// The one that this program has to run, if a test started it.
    pub fn asked_for() -> Option<Self> {
        let name = std::env::var(APP).ok()?;
        Self::ALL.into_iter().find(|known| known.name() == name)
    }

    fn name(self) -> String {
        format!("{} {}", self.framework, self.orm)
    }
}

/// What the copies of one app share. It is gone when this is dropped.
pub struct Home {
    variant: Variant,
    db: TestDb,
    folder: TempDir,
    /// Starts the names of its queues.
    key_prefix: String,
}

impl Home {
    /// `None` if a service is away, or if this program is itself a copy of the app.
    pub async fn new(variant: Variant) -> Option<Self> {
        if Variant::asked_for().is_some() || !available("Redis", &redis_url()).await {
            return None;
        }
        Some(Self {
            variant,
            db: TestDb::create().await?,
            folder: tempfile::tempdir().unwrap(),
            key_prefix: unique("starter"),
        })
    }

    /// Where the app keeps its files.
    pub fn files(&self) -> PathBuf {
        self.folder.path().join("files")
    }

    /// Wait until no job is left, neither waiting nor running nor failed.
    pub async fn finishes_every_job(&self) {
        let ends = async {
            while !self.keys().is_empty() {
                sleep(Duration::from_millis(50)).await;
            }
        };
        timeout(LIMIT, ends).await.expect("jobs are left");
    }

    /// Everything that its queues have in Redis. An empty list or set is no key at all.
    fn keys(&self) -> Vec<String> {
        let pattern = format!("*{}*", self.key_prefix);
        redis().keys(pattern).unwrap()
    }

    /// Start a copy with this command, or with `""` for one that does everything. Returns once it
    /// has opened its port.
    pub async fn start(&self, command: &str) -> Copy {
        loop {
            let (port, log) = (free_port(), self.folder.path().join(unique("log")));
            let mut copy = Copy {
                program: self.program(command, port, &log).spawn().unwrap(),
                address: SocketAddr::from(([127, 0, 0, 1], port)),
                log,
            };
            if copy.is_ready(self.variant).await {
                return copy;
            }
        }
    }

    /// Run the command `check` in production, with these variables. Returns whether all is well, and
    /// the log.
    pub fn check_in_production(&self, variables: &[(&str, &str)]) -> (bool, String) {
        let log = self.folder.path().join(unique("log"));
        let mut program = self.program("check", 0, &log);
        program.env("NOTES_ENV", "production");
        program.envs(variables.iter().copied());
        let ended = program.status().unwrap();
        (ended.success(), fs::read_to_string(log).unwrap())
    }

    /// This test program, as the program of the app. It reads the settings of the starter, and
    /// only what the copies share comes from here.
    fn program(&self, command: &str, port: u16, log: &Path) -> Command {
        let mut program = Command::new(std::env::current_exe().unwrap());
        let log = File::create(log).unwrap();
        program
            .args(command.split_whitespace())
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/starter"))
            .env(APP, self.variant.name())
            .env("NOTES_ENV", "development")
            .env("NOTES_DATABASE_URL", &self.db.config.url)
            .env("NOTES_DATABASE_POOL_SIZE", "3")
            .env("NOTES_REDIS_URL", redis_url())
            .env("NOTES_QUEUE_KEY_PREFIX", &self.key_prefix)
            .env("NOTES_JOBS_LEASE_SECS", "2")
            .env("NOTES_STORAGE_PATH", self.files())
            .env("NOTES_SERVER_PORT", port.to_string())
            .env("NOTES_LOG_FORMAT", "json")
            .stdin(Stdio::null())
            .stderr(log.try_clone().unwrap())
            .stdout(log);
        program
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        // Only a test that failed leaves jobs. The database and the folder go by themselves.
        for key in self.keys() {
            let _: () = redis().del(key).unwrap();
        }
    }
}

fn redis() -> redis::Connection {
    let client = redis::Client::open(redis_url()).unwrap();
    client.get_connection().unwrap()
}

/// One copy of the app that runs. It is killed when this is dropped.
pub struct Copy {
    program: Child,
    pub address: SocketAddr,
    log: PathBuf,
}

impl Copy {
    /// Wait until it has opened its port. `false` if another program was faster to take it.
    async fn is_ready(&mut self, variant: Variant) -> bool {
        let starts = async {
            loop {
                let ended = self.program.try_wait().unwrap();
                let log = self.log();
                if let Some(line) = log.lines().find(|line| line.contains(r#""ready""#)) {
                    assert!(line.contains(variant.framework), "{line}");
                    return true;
                }
                if ended.is_some() {
                    assert!(log.contains("cannot open"), "it did not start:\n{log}");
                    return false;
                }
                sleep(Duration::from_millis(20)).await;
            }
        };
        let ready = timeout(LIMIT, starts).await;
        ready.unwrap_or_else(|_| panic!("it does not start:\n{}", self.log()))
    }

    /// Everything it wrote.
    pub fn log(&self) -> String {
        fs::read_to_string(&self.log).unwrap()
    }

    /// End it at once, without a chance to give back its jobs.
    pub fn kill(&mut self) {
        self.program.kill().unwrap();
        self.program.wait().unwrap();
    }

    /// Ask it to stop, as a release does, and wait until it has.
    pub async fn stop(&mut self) {
        let id = self.program.id().to_string();
        let asked = Command::new("kill").args(["-TERM", &id]).status();
        assert!(asked.unwrap().success());
        let stops = async {
            loop {
                if let Some(status) = self.program.try_wait().unwrap() {
                    return status;
                }
                sleep(Duration::from_millis(20)).await;
            }
        };
        let status = timeout(LIMIT, stops).await.expect("it does not stop");
        assert!(status.success(), "{status}:\n{}", self.log());
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        // It may have ended already, and then there is nothing to do.
        let _ = self.program.kill();
        let _ = self.program.wait();
        if std::thread::panicking() {
            println!(
                "--- the log of the copy on {}\n{}",
                self.address,
                self.log()
            );
        }
    }
}

/// A port that is free now, and that no other test in this program gets.
fn free_port() -> u16 {
    static GIVEN: Mutex<BTreeSet<u16>> = Mutex::new(BTreeSet::new());
    loop {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        if GIVEN.lock().unwrap().insert(port) {
            return port;
        }
    }
}
