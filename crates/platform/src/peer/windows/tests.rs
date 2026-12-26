use super::*;
use std::{
    env,
    fs::{File, OpenOptions},
    hash::{BuildHasher, RandomState},
    io::{Read, Write},
    os::windows::io::FromRawHandle,
    process::{Command, Stdio},
    ptr::null,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX},
    System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_NOWAIT, PIPE_REJECT_REMOTE_CLIENTS},
};

const FIXTURE: &str = "AGENTDROME_TEST_LOCAL_PIPE_NONCE";
const TIMEOUT: Duration = Duration::from_secs(10);

fn name(nonce: u64) -> String {
    format!(r"\\.\pipe\agentdrome-test-{nonce:016x}")
}

struct Pair {
    server: File,
    child: Child,
}

impl Pair {
    fn start(max_instances: u32) -> Self {
        let nonce = RandomState::new().hash_one(process::id());
        let path: Vec<u16> = name(nonce).encode_utf16().chain([0]).collect();
        // SAFETY: path is NUL-terminated and remains live during creation.
        let handle = unsafe {
            CreateNamedPipeW(
                path.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_REJECT_REMOTE_CLIENTS | PIPE_NOWAIT,
                max_instances,
                1024,
                1024,
                0,
                null(),
            )
        };
        assert_ne!(
            handle,
            INVALID_HANDLE_VALUE,
            "{}",
            io::Error::last_os_error()
        );
        // SAFETY: the new named pipe handle is owned only by this File.
        let server = unsafe { File::from_raw_handle(handle) };
        let child = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "peer::windows::tests::verify_live_pipe",
                "--test-threads=1",
            ])
            .env(FIXTURE, nonce.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut pair = Self { server, child };
        let deadline = Instant::now() + TIMEOUT;
        loop {
            // SAFETY: the server is live, non-overlapped and in nonblocking mode.
            // The first successful call may only put this instance into listen mode.
            if unsafe { ConnectNamedPipe(pair.server.as_raw_handle(), null_mut()) } == 0 {
                let e = io::Error::last_os_error();
                match e.raw_os_error().unwrap() as u32 {
                    ERROR_PIPE_CONNECTED => break,
                    ERROR_PIPE_LISTENING => (),
                    _ => panic!("pipe connect: {e}"),
                }
            }
            assert!(pair.child.try_wait().unwrap().is_none(), "client exited");
            assert!(Instant::now() < deadline, "client did not connect");
            thread::sleep(Duration::from_millis(10));
        }
        pair
    }

    fn finish(&mut self) {
        self.server.write_all(b"!").unwrap();
        let deadline = Instant::now() + TIMEOUT;
        // The child drops the client end, then waits for stdin EOF. A PID
        // left over on a broken pipe must not count as a live connection.
        while verify_child(&mut self.child, &self.server).is_ok() {
            assert!(Instant::now() < deadline, "broken pipe was accepted");
            thread::sleep(Duration::from_millis(10));
        }
        assert!(self.child.try_wait().unwrap().is_none());
        drop(self.child.stdin.take());
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "client did not exit");
            thread::sleep(Duration::from_millis(10));
        }
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Pair {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[test]
fn verify_live_pipe() {
    // Run only this test in each child. The fixture selects a nonce, never
    // an arbitrary executable, endpoint or filesystem path.
    if let Ok(value) = env::var(FIXTURE) {
        let mut client = OpenOptions::new()
            .read(true)
            .write(true)
            .open(name(value.parse().unwrap()))
            .unwrap();
        let mut byte = [0];
        client.read_exact(&mut byte).unwrap();
        assert_eq!(&byte, b"!");
        drop(client);
        assert_eq!(io::stdin().read(&mut byte).unwrap(), 0);
        return;
    }
    let mut first = Pair::start(1);
    let mut second = Pair::start(1);
    let ordinary = File::open(env::current_exe().unwrap()).unwrap();
    assert!(verify_child(&mut first.child, &ordinary).is_err());
    assert!(verify_child(&mut second.child, &first.server).is_err());
    verify_child(&mut first.child, &first.server).unwrap();
    first.finish();
    assert!(verify_child(&mut first.child, &first.server).is_err());
    verify_child(&mut second.child, &second.server).unwrap();
    second.finish();
}

#[test]
fn reject_shared_pipe_namespace() {
    let mut shared = Pair::start(2);
    assert!(verify_child(&mut shared.child, &shared.server).is_err());
    shared.finish();
}
