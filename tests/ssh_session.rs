use std::time::{Duration, Instant};

use sscom_rs::config::SshSettings;
use sscom_rs::ssh::{SshConnection, SshEvent};

fn event(connection: &mut SshConnection) -> Option<SshEvent> {
    connection.try_recv()
}

#[test]
fn password_login_and_shell_roundtrip() {
    let Ok(host) = std::env::var("SSCOM_TEST_SSH_HOST") else {
        eprintln!("skipping SSH integration test; SSCOM_TEST_SSH_HOST is not set");
        return;
    };
    let username = std::env::var("SSCOM_TEST_SSH_USER").expect("SSCOM_TEST_SSH_USER");
    let password = std::env::var("SSCOM_TEST_SSH_PASSWORD").expect("SSCOM_TEST_SSH_PASSWORD");
    let port = std::env::var("SSCOM_TEST_SSH_PORT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(22);

    let settings = SshSettings {
        host,
        port,
        username,
        connect_timeout_secs: 8,
    };
    let mut connection = SshConnection::connect(&settings, password, false).unwrap();
    let output = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let started = Instant::now();
    let mut connected = false;
    let mut sent = false;

    while started.elapsed() < Duration::from_secs(15) {
        while let Some(event) = event(&mut connection) {
            match event {
                SshEvent::Connected => connected = true,
                SshEvent::Received(bytes) => output.lock().unwrap().extend_from_slice(&bytes),
                SshEvent::Sent(_) => {}
                SshEvent::Closed(error) => panic!("SSH closed: {error:?}"),
            }
        }

        if connected && !sent {
            connection.send(b"echo SSH_RUST_OK\n".to_vec()).unwrap();
            sent = true;
        }
        if String::from_utf8_lossy(&output.lock().unwrap()).contains("SSH_RUST_OK") {
            connection.close();
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!(
        "timed out; connected={connected}, output={:?}",
        String::from_utf8_lossy(&output.lock().unwrap())
    );
}
