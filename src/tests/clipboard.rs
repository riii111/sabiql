use sabiql_app::model::shared::settings::ClipboardBackend;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::FromRawFd;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use sabiql_app::model::app_state::AppState;
use sabiql_app::ports::outbound::ClipboardWriter;
use sabiql_infra::adapters::RoutingClipboard;
use sabiql_ui::adapters::test_support::probe_frame;
use sabiql_ui::tui::TuiRunner;

#[test]
fn osc52_and_real_renderer_share_stdout_exclusion() {
    if std::env::var_os("SABIQL_OSC52_PTY_CHILD").is_some() {
        exercise_output();
        return;
    }
    let mut master = -1;
    let mut slave = -1;
    let mut size = libc::winsize {
        ws_row: 30,
        ws_col: 120,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // openpty initializes both descriptors on success; each is adopted exactly once below.
    assert_eq!(
        unsafe {
            libc::openpty(
                &raw mut master,
                &raw mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &raw mut size,
            )
        },
        0
    );
    let (mut master, slave) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::clipboard::osc52_and_real_renderer_share_stdout_exclusion",
            "--nocapture",
        ])
        .env("SABIQL_OSC52_PTY_CHILD", "1")
        .stdout(Stdio::from(slave.try_clone().unwrap()))
        .stdin(Stdio::from(slave))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut buffer = [0; 8192];
        loop {
            match master.read(&mut buffer) {
                Ok(0) => break,
                Ok(length) => bytes.extend_from_slice(&buffer[..length]),
                Err(error) if error.raw_os_error() == Some(libc::EIO) => break,
                Err(error) => panic!("PTY read failed: {error}"),
            }
        }
        bytes
    });

    let result = child.wait_with_output().unwrap();
    let output = reader.join().unwrap();

    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let sequence = b"\x1b]52;c;5pel5pys6Kqe8J+Zgg==\x07";
    assert_eq!(
        output
            .windows(sequence.len())
            .filter(|bytes| *bytes == sequence)
            .count(),
        1
    );
    let text = String::from_utf8(output).unwrap();
    let (frame, after_probe) = text.split_once("FRAME_PROBE").unwrap();
    assert!(frame.contains("\x1b["));
    let cursor = after_probe.find("\x1b[2 q").unwrap();
    let copy = after_probe.find("\x1b]52;").unwrap();
    assert!(cursor < copy);
}

fn exercise_output() {
    let clipboard = RoutingClipboard::from_environment();
    let mut tui = TuiRunner::new().unwrap();
    let state = AppState::new("osc52-pty".into());
    let (start, ready) = mpsc::sync_channel(0);
    let (attempt, waiting) = mpsc::sync_channel(0);
    let (done, complete) = mpsc::channel();

    let worker = std::thread::spawn(move || {
        ready.recv().unwrap();
        attempt.send(()).unwrap();
        clipboard
            .copy_text("日本語🙂", ClipboardBackend::Osc52)
            .unwrap();
        done.send(()).unwrap();
    });
    probe_frame(&mut tui, &state, Instant::now(), || {
        let mut stdout = std::io::stdout();
        stdout.write_all(b"FRAME_PROBE").unwrap();
        stdout.flush().unwrap();
        start.send(()).unwrap();
        waiting.recv().unwrap();
        // With the frame lock removed the copy completes before the cursor update.
        assert_eq!(
            complete.recv_timeout(Duration::from_millis(500)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
    })
    .unwrap();
    worker.join().unwrap();
}
