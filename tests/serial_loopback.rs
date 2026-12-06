#![cfg(unix)]
use serialport::{SerialPort, TTYPort};
use sscom_rs::config::SerialSettings;
use sscom_rs::console_login::ConsoleLogin;
use sscom_rs::serial::{SerialConnection, SerialEvent};
use std::io::{Read, Write};
use std::time::{Duration, Instant};

fn wait_sent(c: &SerialConnection) {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(3) {
        match c.try_recv() {
            Ok(SerialEvent::Sent(_)) => return,
            Ok(_) => {}
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(_) => panic!("worker gone"),
        }
    }
    panic!("send timeout");
}

fn recv_until(c: &SerialConnection, needle: Option<&[u8]>, count: usize) -> Vec<u8> {
    let t = Instant::now();
    let mut all = Vec::new();
    while t.elapsed() < Duration::from_secs(3) {
        match c.try_recv() {
            Ok(SerialEvent::Received(b)) => {
                all.extend_from_slice(&b);
                if let Some(n) = needle {
                    if all.windows(n.len()).any(|w| w == n) {
                        return all;
                    }
                } else if all.len() >= count {
                    return all;
                }
            }
            Ok(_) => {}
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(_) => panic!("worker gone"),
        }
    }
    panic!("receive timeout: {all:?}");
}

fn pty() -> (TTYPort, SerialSettings) {
    let (peer, app) = TTYPort::pair().unwrap();
    let s = SerialSettings {
        port: app.name().unwrap(),
        ..Default::default()
    };
    (peer, s)
}

#[test]
fn binary_roundtrip() {
    let (mut peer, s) = pty();
    let mut c = SerialConnection::open(&s, false, false).unwrap();
    let out = vec![0xAA, 0x55, 0, 0xFF];
    c.send(out.clone()).unwrap();
    let mut buf = [0u8; 4];
    peer.read_exact(&mut buf).unwrap();
    assert_eq!(buf.to_vec(), out);
    wait_sent(&c);
    peer.write_all("中文".as_bytes()).unwrap();
    assert_eq!(recv_until(&c, None, 6), "中文".as_bytes());
    c.close();
}

#[test]
fn console_auto_login() {
    let (mut peer, s) = pty();
    let mut c = SerialConnection::open_with_login(
        &s,
        false,
        false,
        Some(ConsoleLogin::new("root", "secret")),
    )
    .unwrap();
    peer.write_all(b"login: ").unwrap();
    let mut u = [0u8; 5];
    peer.read_exact(&mut u).unwrap();
    assert_eq!(&u, b"root\n");
    peer.write_all(b"Password: ").unwrap();
    let mut p = [0u8; 7];
    peer.read_exact(&mut p).unwrap();
    assert_eq!(&p, b"secret\n");
    peer.write_all(b"root@h:~# ").unwrap();
    recv_until(&c, Some(b"root@h:~#"), 0);
    c.close();
}
