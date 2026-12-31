use made_bridge::remote_rpc::{connect_proven, RpcConnection, RpcListener};
use std::{
    io::Write,
    net::{Ipv4Addr, SocketAddr, TcpStream},
    thread,
    time::Duration,
};
#[test]
fn loopback_auth_rejects_foreign_capability_before_state() {
    let listener = RpcListener::bind([7; 32], [3; 16]).unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(addr.ip().is_loopback());
    let mut client = TcpStream::connect(addr).unwrap();
    client.write_all(&[9; 32]).unwrap();
    client.write_all(&[3; 16]).unwrap();
    client.write_all(&1u64.to_be_bytes()).unwrap();
    let stream = loop {
        if let Some(stream) = listener.accept().unwrap() {
            break stream;
        }
        thread::sleep(Duration::from_millis(1));
    };
    assert!(listener.authenticate(stream).is_err());
}
#[test]
fn authenticated_frame_roundtrip_is_bounded_and_epoch_bound() {
    let listener = RpcListener::bind([7; 32], [3; 16]).unwrap();
    let addr = listener.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let stream = loop {
            if let Some(stream) = listener.accept().unwrap() {
                break stream;
            }
            thread::sleep(Duration::from_millis(1));
        };
        let mut connection = listener.authenticate(stream).unwrap();
        assert_eq!(connection.epoch(), 4);
        assert_eq!(connection.read_frame().unwrap(), b"hello");
        connection.write_frame(b"reply").unwrap();
    });
    let mut client = RpcConnection::connect(addr, &[7; 32], &[3; 16], 4).unwrap();
    client.write_frame(b"hello").unwrap();
    assert_eq!(client.read_frame().unwrap(), b"reply");
    worker.join().unwrap();
    let wildcard = SocketAddr::from((Ipv4Addr::UNSPECIFIED, 1234));
    assert!(RpcConnection::connect(wildcard, &[7; 32], &[3; 16], 1).is_err());
}
/// With a wake callback, a connecting client wakes the owner and is waiting
/// in the first accept after the wake; dropping the listener ends its thread.
#[test]
fn a_listener_with_a_wake_callback_wakes_its_owner_for_each_client() {
    use std::sync::{mpsc, Arc, Mutex};
    let mut listener = RpcListener::bind([7; 32], [3; 16]).unwrap();
    let (woke, wakes) = mpsc::channel();
    let woke = Mutex::new(woke);
    listener
        .set_wake(Arc::new(move || {
            let _ = woke.lock().unwrap().send(());
        }))
        .unwrap();
    assert!(listener.accept().unwrap().is_none());
    let addr = listener.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let mut client = RpcConnection::connect(addr, &[7; 32], &[3; 16], 4).unwrap();
        client.write_frame(b"hello").unwrap();
        client
    });
    wakes.recv_timeout(Duration::from_secs(5)).expect("no wake");
    let stream = listener.accept().unwrap().expect("the client woke");
    let mut connection = listener.authenticate(stream).unwrap();
    assert_eq!(connection.read_frame().unwrap(), b"hello");
    drop(worker.join().unwrap());
    drop(listener);
    assert!(matches!(
        wakes.recv_timeout(Duration::from_secs(5)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
}

/// The address of a session that is gone may be another program's: it is told
/// nothing, and what it says is not believed.
#[test]
fn only_the_listener_of_the_session_is_told_who_connects() {
    use std::io::{ErrorKind, Read, Write};
    let limit = std::time::Duration::from_secs(5);
    let listener = RpcListener::bind([7; 32], [3; 16]).unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::scope(|scope| {
        let server = scope.spawn(|| loop {
            if let Some(stream) = listener.accept().unwrap() {
                break listener.authenticate(stream).unwrap().epoch();
            }
        });
        let stream = connect_proven(addr, &[7; 32], limit).unwrap();
        RpcConnection::greet(stream, &[7; 32], &[3; 16], 4).unwrap();
        assert_eq!(server.join().unwrap(), 4);
    });

    let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = other.local_addr().unwrap();
    std::thread::scope(|scope| {
        let heard = scope.spawn(|| {
            let (mut stream, _) = other.accept().unwrap();
            let mut hello = [0; 56];
            stream.read_exact(&mut hello).unwrap();
            stream.write_all(&[7; 32]).unwrap();
            let mut more = Vec::new();
            let _ = stream.read_to_end(&mut more);
            (hello, more)
        });
        let error = connect_proven(addr, &[7; 32], limit).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        let (hello, more) = heard.join().unwrap();
        assert!(!hello.windows(8).any(|part| part == [7; 8]) && more.is_empty());
    });
}
