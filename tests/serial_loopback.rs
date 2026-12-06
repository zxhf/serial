#![cfg(unix)]

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use serialport::{SerialPort, TTYPort};
use sscom_rs::config::SerialSettings;
use sscom_rs::console_login::ConsoleLogin;
use sscom_rs::serial::{SerialConnection, SerialEvent};

fn receive_until(connection: &SerialConnection, expected: usize) -> Vec<u8> {
    let start = Instant::now();
    let mut received = Vec::new();
    while start.elapsed() < Duration::from_secs(3) {
        match connection.try_recv() {
            Ok(SerialEvent::Received(bytes)) => {
                received.extend_from_slice(&bytes);
                if received.len() >= expected {
                    return received;
                }
            }
            Ok(SerialEvent::Sent(_)) => {}
            Ok(SerialEvent::Closed(error)) => panic!("serial closed unexpectedly: {error:?}"),
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                panic!("serial worker disconnected")
            }
        }
    }
    panic!(
        "timed out waiting for {expected} bytes; got {}",
        received.len()
    );
}

fn wait_for_sent(connection: &SerialConnection) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        match connection.try_recv() {
            Ok(SerialEvent::Sent(_)) => return,
            Ok(SerialEvent::Received(_)) => {}
            Ok(SerialEvent::Closed(error)) => panic!("serial closed unexpectedly: {error:?}"),
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                panic!("serial worker disconnected")
            }
        }
    }
    panic!("timed out waiting for send completion");
}

#[test]
fn sends_and_receives_binary_data() {
    let (mut peer, app_port) = TTYPort::pair().expect("create PTY pair");
    let settings = SerialSettings {
        port: app_port.name().expect("app port name"),
        baud_rate: 115_200,
        ..SerialSettings::default()
    };
    let mut connection = SerialConnection::open(&settings, false, false).expect("open app port");

    let outbound = vec![0xAA, 0x55, 0x00, 0xFF, 0x0D, 0x0A];
    connection.send(outbound.clone()).unwrap();
    let mut from_app = vec![0_u8; outbound.len()];
    peer.read_exact(&mut from_app).expect("read app outbound");
    assert_eq!(from_app, outbound);
    wait_for_sent(&connection);

    let inbound = "中文串口助手".as_bytes().to_vec();
    peer.write_all(&inbound).expect("write peer input");
    let received = receive_until(&connection, inbound.len());
    assert_eq!(received, inbound);

    connection.close();
}

fn receive_until_contains(connection: &SerialConnection, expected: &[u8]) -> Vec<u8> {
    let start = Instant::now();
    let mut received = Vec::new();
    while start.elapsed() < Duration::from_secs(3) {
        match connection.try_recv() {
            Ok(SerialEvent::Received(bytes)) => {
                received.extend_from_slice(&bytes);
                if received
                    .windows(expected.len())
                    .any(|window| window == expected)
                {
                    return received;
                }
            }
            Ok(SerialEvent::Sent(_)) => {}
            Ok(SerialEvent::Closed(error)) => panic!("serial closed unexpectedly: {error:?}"),
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                panic!("serial worker disconnected")
            }
        }
    }
    panic!("timed out waiting for {expected:?}; got {received:?}");
}

#[test]
fn console_login_answers_username_and_password() {
    let (mut peer, app_port) = TTYPort::pair().expect("create PTY pair");
    let settings = SerialSettings {
        port: app_port.name().expect("app port name"),
        ..SerialSettings::default()
    };
    let login = ConsoleLogin::new("root", "secret");
    let mut connection =
        SerialConnection::open_with_login(&settings, false, false, Some(login)).unwrap();

    peer.write_all(b"Ubuntu Linux\nlogin: ").unwrap();
    let mut username = [0_u8; 5];
    peer.read_exact(&mut username).unwrap();
    assert_eq!(&username, b"root\n");

    peer.write_all(b"Password: ").unwrap();
    let mut password = [0_u8; 7];
    peer.read_exact(&mut password).unwrap();
    assert_eq!(&password, b"secret\n");

    peer.write_all(b"root@host:~# ").unwrap();
    receive_until_contains(&connection, b"root@host:~# ");
    connection.close();
}
