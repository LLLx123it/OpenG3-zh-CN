// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! Child-process helpers: no console window (Windows), hard timeouts, and
//! output capture that never hangs on a pipe inherited by a background daemon
//! (adb may start its server from inside a client call).

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// A [`Command`] for `exe` that does not pop a console window on Windows.
pub fn command(exe: &Path) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW
        c.creation_flags(0x0800_0000);
    }
    c
}

pub struct Out {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Out {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).replace("\r\n", "\n")
    }
    pub fn err_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).trim().to_string()
    }
}

struct Sink {
    buf: Mutex<Vec<u8>>,
    done: Mutex<bool>,
}

fn reader(mut src: impl Read + Send + 'static) -> Arc<Sink> {
    let sink = Arc::new(Sink { buf: Mutex::new(Vec::new()), done: Mutex::new(false) });
    let s = sink.clone();
    thread::spawn(move || {
        let mut chunk = [0u8; 16384];
        loop {
            match src.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => s.buf.lock().unwrap().extend_from_slice(&chunk[..n]),
            }
        }
        *s.done.lock().unwrap() = true;
    });
    sink
}

/// Run `cmd` to completion, or kill it after `timeout`.
pub fn run(mut cmd: Command, timeout: Duration) -> Result<Out, String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("spawn failed: {e}"))?;
    let out = reader(child.stdout.take().unwrap());
    let err = reader(child.stderr.take().unwrap());
    let t0 = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if t0.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("timed out after {} s", timeout.as_secs()));
            }
            Ok(None) => thread::sleep(Duration::from_millis(15)),
            Err(e) => return Err(format!("wait failed: {e}")),
        }
    };
    // Give the readers a moment to hit EOF, but never block on a pipe that a
    // detached daemon may still hold open.
    let t1 = Instant::now();
    while t1.elapsed() < Duration::from_millis(500) {
        if *out.done.lock().unwrap() && *err.done.lock().unwrap() {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let stdout = std::mem::take(&mut *out.buf.lock().unwrap());
    let stderr = std::mem::take(&mut *err.buf.lock().unwrap());
    Ok(Out { code: status.code(), stdout, stderr })
}

/// Run with all standard handles on the null device (for daemons such as
/// `adb start-server`).
pub fn run_detached(mut cmd: Command, timeout: Duration) -> Result<Option<i32>, String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|e| format!("spawn failed: {e}"))?;
    let t0 = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return Ok(st.code()),
            Ok(None) if t0.elapsed() > timeout => {
                let _ = child.kill();
                return Err("timed out".into());
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(e.to_string()),
        }
    }
}
