//! Starting shutdown when the operating system asks for it.

use std::io;
use std::sync::mpsc;

use crate::runtime::{Shutdown, ShutdownTimings};

impl Shutdown {
    /// Create a handle triggered by SIGTERM or Ctrl+C. A second signal exits the
    /// process immediately. Must be called inside a Tokio runtime.
    ///
    /// Signals are handled on their own thread, so the second one works even when the
    /// service's runtime is blocked. The exit code is 128 plus the signal number.
    pub fn on_signal(timings: ShutdownTimings) -> io::Result<Self> {
        let shutdown = Self::new(timings);
        let handle = shutdown.clone();
        let (installed, result) = mpsc::channel();
        std::thread::Builder::new()
            .name("shutdown-signals".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_io()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => return drop(installed.send(Err(error))),
                };
                runtime.block_on(async move {
                    let mut signals = match Signals::install() {
                        Ok(signals) => signals,
                        Err(error) => return drop(installed.send(Err(error))),
                    };
                    let _ = installed.send(Ok(()));
                    signals.next().await;
                    handle.trigger();
                    let code = signals.next().await;
                    tracing::warn!("second signal received, exiting immediately");
                    std::process::exit(code);
                });
            })?;
        result.recv().map_err(io::Error::other)??;
        Ok(shutdown)
    }
}

#[cfg(unix)]
struct Signals {
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl Signals {
    fn install() -> io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
        })
    }

    /// Wait for a signal and return the exit code it stands for.
    async fn next(&mut self) -> i32 {
        tokio::select! {
            _ = self.interrupt.recv() => 130,
            _ = self.terminate.recv() => 143,
        }
    }
}

#[cfg(windows)]
struct Signals(tokio::signal::windows::CtrlC);

#[cfg(windows)]
impl Signals {
    fn install() -> io::Result<Self> {
        tokio::signal::windows::ctrl_c().map(Self)
    }

    /// Wait for Ctrl+C and return the exit code it stands for.
    async fn next(&mut self) -> i32 {
        self.0.recv().await;
        130
    }
}
