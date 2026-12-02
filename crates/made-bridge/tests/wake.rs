mod common;

use std::net::TcpStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;

fn wait_until_count(count: &AtomicUsize, above: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while count.load(Ordering::SeqCst) <= above {
        assert!(Instant::now() < deadline, "no wake");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn wake_follows_a_connection_and_a_snapshot() {
    let (token, handle) = start_bridge();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    handle.set_wake(Arc::new(move || {
        seen.fetch_add(1, Ordering::SeqCst);
    }));

    // A connection that has not authenticated queues nothing: no wake.
    let mut socket = connect(&handle);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(count.load(Ordering::SeqCst), 0);

    authenticate(&handle, &mut socket, &token);
    wait_until_count(&count, 0);
    assert!(
        matches!(
            handle.try_recv(),
            Ok(made_bridge::server::BridgeEvent::Connected(_))
        ),
        "the wake announced the connection"
    );

    let before = count.load(Ordering::SeqCst);
    let alpha = test_path("alpha");
    send(
        &mut socket,
        &state(
            1,
            Some("session-a"),
            vec![session("session-a", "Alpha", true, Some(&alpha))],
        ),
    );
    wait_until_count(&count, before);
    assert!(matches!(
        handle.try_recv(),
        Ok(made_bridge::server::BridgeEvent::State(_))
    ));
}

/// The accept thread blocks in `accept` with no timer. Shutdown reaches it
/// with a connection to the listener, so it ends at once and releases the port
/// instead of waiting out a poll period.
#[test]
fn blocked_accept_thread_ends_promptly_on_shutdown() {
    let (_token, handle) = start_bridge();
    let address = handle.local_addr();
    std::thread::sleep(Duration::from_millis(50));

    let started = Instant::now();
    handle.shutdown().expect("shutdown");
    assert!(
        started.elapsed() < Duration::from_millis(400),
        "shutdown took {:?}",
        started.elapsed()
    );
    assert!(
        TcpStream::connect_timeout(&address, Duration::from_millis(500)).is_err(),
        "the listener is closed once the accept thread ended"
    );
}

/// An idle authenticated connection sleeps on its socket and doorbell until the
/// next heartbeat (5 s by default): it makes no pass of its loop meanwhile, yet
/// a queued command still reaches the peer at once.
#[test]
fn idle_connection_thread_does_not_loop_but_commands_arrive_at_once() {
    let (token, handle) = start_bridge();
    let mut socket = connect(&handle);
    authenticate(&handle, &mut socket, &token);
    wait_for(&handle, |event| {
        matches!(event, made_bridge::server::BridgeEvent::Connected(_))
    });
    std::thread::sleep(Duration::from_millis(100));
    let before = handle.connection_loop_passes();
    std::thread::sleep(Duration::from_millis(1500));
    let idle = handle.connection_loop_passes() - before;
    assert!(idle <= 1, "idle connection looped {idle} times in 1.5 s");

    let started = Instant::now();
    handle.ping().expect("queue ping");
    let message = read_json(&mut socket);
    assert_eq!(message["type"], "ping");
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "command took {:?}",
        started.elapsed()
    );
}
