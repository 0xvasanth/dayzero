//! Sends real signals to a child process: this test binary, running `child` below.
#![cfg(unix)]

use std::{
    io::{BufRead, BufReader},
    process::{Child, ChildStdout, Command, Stdio},
    time::Duration,
};

use dayzero::runtime::{Shutdown, ShutdownTimings};

const MODE: &str = "SIGNAL_TEST_CHILD";

/// Not a test of its own: does nothing unless started by the tests below.
#[test]
fn child() {
    let Ok(mode) = std::env::var(MODE) else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let shutdown = Shutdown::on_signal(ShutdownTimings::default()).unwrap();
        shutdown.on_cleanup("report", || async { println!("\ncleaned") });
        println!("\nready");
        shutdown.triggered().await;
        println!("\ntriggered");
        if mode == "stuck" {
            // Block the only runtime thread; the second signal must still get through.
            std::thread::sleep(Duration::from_secs(20));
        }
        shutdown.run_cleanup().await;
    });
}

fn start(mode: &str) -> (Child, BufReader<ChildStdout>) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child", "--nocapture"])
        .env(MODE, mode)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    wait_for(&mut output, "ready");
    (child, output)
}

fn wait_for(output: &mut impl BufRead, expected: &str) {
    let found = output.lines().any(|line| line.unwrap() == expected);
    assert!(found, "child exited without printing {expected:?}");
}

fn send(child: &Child, signal: &str) {
    let status = Command::new("kill")
        .args([signal, &child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn first_signal_starts_a_clean_shutdown() {
    for signal in ["-TERM", "-INT"] {
        let (mut child, mut output) = start("clean");
        send(&child, signal);
        wait_for(&mut output, "triggered");
        wait_for(&mut output, "cleaned");
        assert!(child.wait().unwrap().success());
    }
}

#[test]
fn second_signal_exits_even_when_the_runtime_is_blocked() {
    for (signal, code) in [("-TERM", 143), ("-INT", 130)] {
        let (mut child, mut output) = start("stuck");
        send(&child, "-TERM");
        wait_for(&mut output, "triggered");
        send(&child, signal);
        assert_eq!(child.wait().unwrap().code(), Some(code));
    }
}
