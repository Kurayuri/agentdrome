use super::verify_child;
use std::{
    env, fs,
    io::{self, Read, Write},
    net::Shutdown,
    os::{
        fd::OwnedFd,
        unix::{
            fs::PermissionsExt,
            net::{UnixDatagram, UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::{Builder, TempDir};

const TIMEOUT: Duration = Duration::from_secs(10);
const PREFIX: &str = "ad-peer-test-";
const CHILD: &str = "AGENTDROME_TEST_CHILD_PEER";

fn bounded<T>(mut poll: impl FnMut() -> io::Result<Option<T>>) -> io::Result<T> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(value) = poll()? {
            return Ok(value);
        }
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn configure(stream: &UnixStream) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))
}

struct TestChild(Child);

impl Drop for TestChild {
    fn drop(&mut self) {
        // Only our test binary can be targeted, including on timeout or panic.
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

struct Connection {
    stream: UnixStream,
    child: TestChild,
    directory: TempDir,
}

impl Connection {
    fn open() -> io::Result<Self> {
        let directory = Builder::new()
            .prefix(PREFIX)
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")?;
        let listener = UnixListener::bind(directory.path().join("peer"))?;
        listener.set_nonblocking(true)?;
        let mut child = TestChild(
            Command::new(env::current_exe()?)
                .args(["--exact", thread::current().name().unwrap()])
                .env_clear()
                .env(CHILD, directory.path())
                .current_dir(directory.path())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        );
        let stream = bounded(|| {
            if child.0.try_wait()?.is_some() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            match listener.accept() {
                Ok((socket, _)) => Ok(Some(socket)),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
                Err(e) => Err(e),
            }
        })?;
        configure(&stream)?;
        Ok(Self {
            stream,
            child,
            directory,
        })
    }

    fn read_marker(&mut self) -> io::Result<()> {
        let mut marker = [0];
        self.stream.read_exact(&mut marker)?;
        assert_eq!(marker, *b"x");
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        self.read_marker()?;
        self.stream.write_all(b"y")?;
        self.wait()
    }

    fn wait(&mut self) -> io::Result<()> {
        assert!(bounded(|| self.child.0.try_wait())?.success());
        Ok(())
    }
}

fn fixture(test: impl FnOnce(&mut Connection) -> io::Result<()>) -> io::Result<()> {
    if let Some(path) = env::var_os(CHILD) {
        let dir = PathBuf::from(path);
        assert_eq!(dir.parent(), Some(Path::new("/tmp")));
        assert!(
            dir.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(PREFIX)
        );
        assert_eq!(env::current_dir()?, dir.canonicalize()?);
        let mut socket = UnixStream::connect("peer")?;
        configure(&socket)?;
        socket.write_all(b"x")?;
        let mut marker = [0];
        socket.read_exact(&mut marker)?;
        match marker {
            [b'y'] => return Ok(()),
            [b'c'] => drop(socket),
            [b'b'] => {
                socket.write_all(b"z")?;
                drop(socket);
            }
            [b'w'] => socket.shutdown(Shutdown::Write)?,
            _ => panic!("unexpected test command"),
        }
        // Stay alive after the close. Synchronize out of band so the parent
        // can check the stream even when there is unread data at EOF.
        fs::write("closed", [])?;
        return bounded(|| Ok(Path::new("release").try_exists()?.then_some(())));
    }
    test(&mut Connection::open()?)
}

#[test]
fn accepts_running_child_without_consuming_data_and_rejects_exit() -> io::Result<()> {
    fixture(|peer| {
        verify_child(&mut peer.child.0, &peer.stream)?;
        peer.finish()?;
        let failure = verify_child(&mut peer.child.0, &peer.stream).unwrap_err();
        assert_eq!(failure.kind(), io::ErrorKind::NotConnected);
        Ok(())
    })
}

fn disconnect(command: u8) -> io::Result<()> {
    fixture(|peer| {
        peer.read_marker()?;
        // The client is waiting for a command and there is no pending byte.
        verify_child(&mut peer.child.0, &peer.stream)?;
        peer.stream.write_all(&[command])?;
        let closed = peer.directory.path().join("closed");
        bounded(|| Ok(closed.try_exists()?.then_some(())))?;
        assert!(verify_child(&mut peer.child.0, &peer.stream).is_err());
        assert!(peer.child.0.try_wait()?.is_none());
        if command == b'b' {
            let mut marker = [0];
            peer.stream.read_exact(&mut marker)?;
            assert_eq!(marker, *b"z");
        }
        fs::write(peer.directory.path().join("release"), [])?;
        peer.wait()
    })
}

#[test]
fn accepts_idle_stream_but_rejects_disconnect_while_child_stays_alive() -> io::Result<()> {
    disconnect(b'c')
}

#[test]
fn rejects_disconnect_without_draining_buffered_data() -> io::Result<()> {
    disconnect(b'b')
}

#[test]
fn rejects_write_shutdown_even_though_client_can_still_read() -> io::Result<()> {
    disconnect(b'w')
}

#[test]
fn rejects_a_different_live_child_of_the_same_user() -> io::Result<()> {
    fixture(|peer| {
        let mut other = Connection::open()?;
        let failure = verify_child(&mut other.child.0, &peer.stream).unwrap_err();
        assert_eq!(failure.kind(), io::ErrorKind::PermissionDenied);
        verify_child(&mut other.child.0, &other.stream)?;
        verify_child(&mut peer.child.0, &peer.stream)?;
        other.finish()?;
        peer.finish()
    })
}

#[test]
fn rejects_non_stream_and_unconnected_descriptors() -> io::Result<()> {
    fixture(|peer| {
        let dir = peer.directory.path();
        let datagram = UnixDatagram::bind(dir.join("local"))?;
        let _remote = UnixDatagram::bind(dir.join("remote"))?;
        datagram.connect(dir.join("remote"))?;
        let (pair, _other) = UnixStream::pair()?;
        for fd in [
            OwnedFd::from(datagram),
            OwnedFd::from(UnixListener::bind(dir.join("listener"))?),
            OwnedFd::from(fs::File::create(dir.join("file"))?),
            OwnedFd::from(pair),
        ] {
            assert!(verify_child(&mut peer.child.0, &UnixStream::from(fd)).is_err());
        }
        verify_child(&mut peer.child.0, &peer.stream)?;
        peer.finish()
    })
}
