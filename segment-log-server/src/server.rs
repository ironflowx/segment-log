//! The connections of one server process and the decision to stop it (ADR 0058).

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Why the server stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Sealed,
    /// A stop signal, by its name.
    Signal(&'static str),
    /// The supervisor restarts the server, and the new open recovers the log.
    Poisoned,
}

impl Stop {
    /// The exit status (ADR 0058).
    pub fn code(self) -> u8 {
        match self {
            Stop::Sealed | Stop::Signal(_) => 0,
            Stop::Poisoned => 2,
        }
    }
}

type CloseReads = Box<dyn Fn() + Send>;

pub struct Server {
    state: Mutex<State>,
    changed: Condvar,
    max_connections: usize,
}

struct State {
    /// For each open connection, a way to end its reads, so its reader stops taking requests.
    connections: HashMap<u64, CloseReads>,
    next: u64,
    stop: Option<Stop>,
}

impl Server {
    pub fn new(max_connections: usize) -> Arc<Server> {
        Arc::new(Server {
            state: Mutex::new(State {
                connections: HashMap::new(),
                next: 0,
                stop: None,
            }),
            changed: Condvar::new(),
            max_connections,
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // A panic while holding this lock leaves only plain data behind, so keep going.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A slot for a new connection, or `None` when the server is full or stopping.
    pub fn admit(self: &Arc<Self>, close_reads: CloseReads) -> Option<Slot> {
        let mut state = self.lock();
        if state.stop.is_some() || state.connections.len() >= self.max_connections {
            return None;
        }
        let id = state.next;
        state.next += 1;
        state.connections.insert(id, close_reads);
        Some(Slot {
            server: Arc::clone(self),
            id,
        })
    }

    /// Stops the server. The first call decides the reason. Every connection stops
    /// reading requests; its writer still answers the ones already read.
    pub fn stop(&self, reason: Stop) {
        let mut state = self.lock();
        if state.stop.is_none() {
            state.stop = Some(reason);
            state.connections.values().for_each(|close| close());
            self.changed.notify_all();
        }
    }

    pub fn wait_for_stop(&self) -> Stop {
        let mut state = self.lock();
        loop {
            if let Some(reason) = state.stop {
                return reason;
            }
            state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Waits until every connection has finished, or until `limit` passes. The limit exists
    /// because a client that never reads keeps its writer blocked forever. Returns how many
    /// connections are still open.
    pub fn wait_until_idle(&self, limit: Duration) -> usize {
        let deadline = Instant::now() + limit;
        let mut state = self.lock();
        while !state.connections.is_empty() {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        state.connections.len()
    }
}

/// One connection's place in the server, released when both of its threads have dropped it.
pub struct Slot {
    pub server: Arc<Server>,
    id: u64,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut state = self.server.lock();
        state.connections.remove(&self.id);
        self.server.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn the_cap_and_a_stop_refuse_new_connections() {
        let server = Server::new(1);
        let first = server.admit(Box::new(|| {})).unwrap();
        assert!(server.admit(Box::new(|| {})).is_none());
        drop(first);
        let _second = server.admit(Box::new(|| {})).unwrap();
        server.stop(Stop::Poisoned);
        drop(_second);
        assert!(server.admit(Box::new(|| {})).is_none());
    }

    #[test]
    fn stop_closes_every_connections_reads_once_and_keeps_the_first_reason() {
        let server = Server::new(4);
        let closed = Arc::new(AtomicUsize::new(0));
        let slots: Vec<Slot> = (0..3)
            .map(|_| {
                let closed = Arc::clone(&closed);
                server
                    .admit(Box::new(move || {
                        closed.fetch_add(1, Ordering::SeqCst);
                    }))
                    .unwrap()
            })
            .collect();
        server.stop(Stop::Poisoned);
        server.stop(Stop::Sealed);
        assert_eq!(closed.load(Ordering::SeqCst), 3);
        assert_eq!(server.wait_for_stop(), Stop::Poisoned);
        let waiter = {
            let server = Arc::clone(&server);
            std::thread::spawn(move || server.wait_until_idle(Duration::from_secs(10)))
        };
        drop(slots);
        assert_eq!(waiter.join().unwrap(), 0);
    }

    #[test]
    fn waiting_for_idle_gives_up_at_the_limit() {
        let server = Server::new(1);
        let _slot = server.admit(Box::new(|| {})).unwrap();
        let start = Instant::now();
        assert_eq!(server.wait_until_idle(Duration::from_millis(50)), 1);
        assert!(start.elapsed() >= Duration::from_millis(50));
    }
}
