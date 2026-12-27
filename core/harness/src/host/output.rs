use std::io::{self, BufRead, BufReader, Cursor, Write};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct SharedWriter {
    inner: Arc<Mutex<Box<dyn Write + Send>>>,
}

impl SharedWriter {
    pub fn new(writer: Box<dyn Write + Send>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(writer)),
        }
    }

    pub fn stdout() -> Self {
        Self::new(Box::new(io::stdout()))
    }

    pub fn stderr() -> Self {
        Self::new(Box::new(io::stderr()))
    }

    pub fn write_bytes(&self, bytes: &[u8]) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = guard.write_all(bytes);
    }

    pub fn write_str(&self, text: &str) {
        self.write_bytes(text.as_bytes());
    }

    pub fn flush(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = guard.flush();
    }
}

pub struct HostStreams {
    pub stdin: Box<dyn BufRead>,
    pub stdout: SharedWriter,
    pub stderr: SharedWriter,
    injected: bool,
}

impl HostStreams {
    pub fn new(
        stdin: Box<dyn BufRead>,
        stdout: SharedWriter,
        stderr: SharedWriter,
    ) -> Self {
        Self {
            stdin,
            stdout,
            stderr,
            injected: true,
        }
    }

    pub fn stdio() -> Self {
        Self {
            stdin: Box::new(BufReader::new(io::stdin())),
            stdout: SharedWriter::stdout(),
            stderr: SharedWriter::stderr(),
            injected: false,
        }
    }

    pub fn is_injected(&self) -> bool {
        self.injected
    }

    pub fn take_stdin(&mut self) -> Box<dyn BufRead> {
        std::mem::replace(&mut self.stdin, Box::new(Cursor::new(Vec::new())))
    }
}
