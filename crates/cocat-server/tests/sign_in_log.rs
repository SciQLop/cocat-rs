//! Alone in its process: tracing remembers for the whole process that a line has no listener,
//! so a test signing in beside this one would silence it.

mod ui_support;

use ui_support::Fixture;

/// The log lines written on this thread while `_guard` lives.
#[derive(Clone, Default)]
struct Log(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    fn take(&self) -> String {
        String::from_utf8(std::mem::take(&mut *self.0.lock().unwrap())).unwrap()
    }
}

#[tokio::test]
async fn a_refused_sign_in_logs_why_but_neither_address_nor_password() {
    let fixture = Fixture::start().await;
    fixture.verified("logged@example.org").await;
    let log = Log::default();
    let writer = log.clone();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish(),
    );

    for (address, reason) in [
        ("logged@example.org", "wrong password"),
        ("unlogged@example.org", "unknown address"),
    ] {
        fixture.login(address, "not-the-password", None).await;
        let lines = log.take();
        assert!(lines.contains("sign-in refused"), "{lines}");
        assert!(lines.contains(reason), "{lines}");
        assert!(!lines.contains("logged@example.org"), "{lines}");
        assert!(!lines.contains("not-the-password"), "{lines}");
    }
}
