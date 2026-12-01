//! The local channel AI agents control the open Clipra window through (`clipra --mcp`,
//! docs/agents/control.md): one stream socket per user that the window listens on and the agent's
//! bridge connects to.
//!
//! On Unix it is a Unix domain socket in the user's runtime folder (`$XDG_RUNTIME_DIR`, which
//! only the user can enter), or under `app/tech.idct.Clipra` in it inside the Flatpak sandbox,
//! the folder every instance of the app shares. Windows gets a named pipe with the port; until
//! then it has no channel and agents edit without the window.

use std::io::{self, Read, Write};
use std::path::PathBuf;

/// A connection between the window and an agent's bridge.
pub struct ControlStream(imp::Stream);

impl ControlStream {
    /// A second handle on the same connection, so one thread reads while another writes.
    pub fn try_clone(&self) -> io::Result<Self> {
        self.0.try_clone().map(Self)
    }
}

impl Read for ControlStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for ControlStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// The window's end: accepts the bridges. Dropping it removes the socket.
pub struct ControlListener(imp::Listener);

impl ControlListener {
    /// Listens on the channel. Fails with [`io::ErrorKind::AddrInUse`] when another Clipra
    /// window listens there already (that window keeps it), and with
    /// [`io::ErrorKind::Unsupported`] on systems without a channel yet.
    pub fn bind() -> io::Result<Self> {
        imp::Listener::bind().map(Self)
    }

    /// Waits for the next bridge.
    pub fn accept(&self) -> io::Result<ControlStream> {
        self.0.accept().map(ControlStream)
    }
}

/// Connects to the open Clipra window; fails at once when none listens.
pub fn connect_control() -> io::Result<ControlStream> {
    imp::connect().map(ControlStream)
}

/// Where the channel is, for messages and diagnostics; `None` on systems without one.
pub fn control_address() -> Option<PathBuf> {
    imp::address()
}

/// Starts `program` with `args` on its own, with no standard input or output, so it outlives
/// the process that started it and writes nothing into that process's output (an agent's
/// bridge opening the window: its standard output is the agent's protocol).
pub fn start_detached(program: &std::path::Path, args: &[String]) -> io::Result<()> {
    use std::process::{Command, Stdio};
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        // A process group of its own: the agent stopping the bridge's group leaves it be.
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP.
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    command.spawn().map(drop)
}

#[cfg(unix)]
mod imp {
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;

    pub type Stream = UnixStream;

    /// The socket's folder: the runtime folder (only the user's), else the cache folder.
    fn folder() -> PathBuf {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && p.is_dir());
        match runtime {
            // Every sandbox of the app shares this one; the rest of the runtime folder is its own.
            Some(dir) if crate::is_flatpak() => dir.join("app").join(crate::APP_ID),
            Some(dir) => dir.join("clipra"),
            None => crate::AppDirs::system().cache,
        }
    }

    pub fn address() -> Option<PathBuf> {
        Some(folder().join("control.sock"))
    }

    pub fn connect() -> io::Result<UnixStream> {
        UnixStream::connect(folder().join("control.sock"))
    }

    pub struct Listener {
        listener: UnixListener,
        path: PathBuf,
    }

    impl Listener {
        pub fn bind() -> io::Result<Self> {
            let dir = folder();
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)?;
            let path = dir.join("control.sock");
            if path.exists() {
                if UnixStream::connect(&path).is_ok() {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "another Clipra window takes the agents' commands",
                    ));
                }
                // Left by a window that ended without cleaning up.
                std::fs::remove_file(&path)?;
            }
            let listener = UnixListener::bind(&path)?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            Ok(Self { listener, path })
        }

        pub fn accept(&self) -> io::Result<UnixStream> {
            self.listener.accept().map(|(stream, _)| stream)
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            std::fs::remove_file(&self.path).ok();
        }
    }
}

#[cfg(not(unix))]
mod imp {
    use std::io::{self, Read, Write};
    use std::path::PathBuf;

    fn unsupported() -> io::Error {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "agents can't reach the Clipra window on this system yet",
        )
    }

    /// No channel here: a stream that is never made.
    pub enum Stream {}

    impl Stream {
        pub fn try_clone(&self) -> io::Result<Self> {
            match *self {}
        }
    }

    impl Read for Stream {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            match *self {}
        }
    }

    impl Write for Stream {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            match *self {}
        }

        fn flush(&mut self) -> io::Result<()> {
            match *self {}
        }
    }

    pub enum Listener {}

    impl Listener {
        pub fn bind() -> io::Result<Self> {
            Err(unsupported())
        }

        pub fn accept(&self) -> io::Result<Stream> {
            match *self {}
        }
    }

    pub fn connect() -> io::Result<Stream> {
        Err(unsupported())
    }

    pub fn address() -> Option<PathBuf> {
        None
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};

    #[test]
    fn a_bridge_reaches_the_window_and_a_second_window_is_refused() {
        let root = std::env::temp_dir().join(format!("clipra-control-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        // SAFETY: the test sets the variable before any thread of its own reads it; the other
        // tests of this crate don't read it.
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", &root) };
        let listener = ControlListener::bind().unwrap();
        let mut bridge = connect_control().unwrap();
        let mut window = listener.accept().unwrap();
        bridge.write_all(b"hello\n").unwrap();
        let mut line = String::new();
        BufReader::new(&mut window).read_line(&mut line).unwrap();
        assert_eq!(line, "hello\n");
        // A second window finds the first one listening (its probe is one more connection the
        // first one sees end at once) and leaves the socket to it.
        let second = ControlListener::bind().err().map(|e| e.kind());
        assert_eq!(second, Some(io::ErrorKind::AddrInUse));
        let socket = control_address().unwrap();
        assert!(socket.exists());
        drop(listener);
        assert!(!socket.exists());
        assert!(connect_control().is_err());
        std::fs::remove_dir_all(root).ok();
    }
}
