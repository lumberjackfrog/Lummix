use super::{artwork, player, Signal};
use serde_json::Value;
use std::{
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const RETRY: Duration = Duration::from_secs(20);
type Loader = dyn Fn(&str) -> Value + Send + Sync;

struct Cached {
    item: String,
    retry_at: Instant,
    result: Arc<Value>,
}

#[derive(Default)]
struct State {
    observed: Option<Instant>,
    selected: Option<String>,
    cached: Option<Cached>,
    loading: bool,
    closed: bool,
    worker: Option<JoinHandle<()>>,
}

impl State {
    fn cached(&self, item: &str) -> Option<Arc<Value>> {
        let entry = self.cached.as_ref()?;
        (entry.item == item && (!entry.result.is_null() || Instant::now() < entry.retry_at))
            .then(|| entry.result.clone())
    }
}

pub(super) struct FallbackArt {
    state: Arc<Mutex<State>>,
    loader: Arc<Loader>,
    signal: Arc<Signal>,
}

impl FallbackArt {
    pub(super) fn new(
        signal: Arc<Signal>,
        loader: impl Fn(&str) -> Value + Send + Sync + 'static,
    ) -> Self {
        Self {
            state: Arc::default(),
            loader: Arc::new(loader),
            signal,
        }
    }

    pub(super) fn read(
        &self,
        observed: Instant,
        url: Option<&str>,
        previous: Option<&str>,
    ) -> Value {
        let item = url.and_then(artwork::item_url);
        let mut state = self.state.lock().unwrap();
        if state.closed || state.observed.is_some_and(|last| last > observed) {
            return Value::Null;
        }
        state.observed = Some(observed);
        state.selected.clone_from(&item);
        let Some(item) = item else { return Value::Null };
        if let Some(art) = state.cached(&item) {
            drop(state);
            return player::artwork_response(&art, previous);
        }
        if !state.loading {
            let (shared, load, signal) =
                (self.state.clone(), self.loader.clone(), self.signal.clone());
            let first = item.clone();
            match thread::Builder::new()
                .name("Lummix public artwork".into())
                .spawn(move || load_selected(first, shared, load, signal))
            {
                Ok(worker) => {
                    state.loading = true;
                    state.worker = Some(worker);
                }
                Err(_) => {
                    state.cached = Some(Cached {
                        item,
                        retry_at: Instant::now() + RETRY,
                        result: Arc::new(Value::Null),
                    })
                }
            }
        }
        Value::Null
    }

    pub(super) fn shutdown(&self) {
        let worker = {
            let mut state = self.state.lock().unwrap();
            state.closed = true;
            state.selected = None;
            state.worker.take()
        };
        if let Some(worker) = worker {
            let _ = worker.join();
        }
    }
}

// One fetch/decode at a time. While one is running, only the newest requested URL survives.
fn load_selected(
    mut item: String,
    shared: Arc<Mutex<State>>,
    load: Arc<Loader>,
    signal: Arc<Signal>,
) {
    loop {
        let retry_at = Instant::now() + RETRY;
        let result = load(&item);
        let mut state = shared.lock().unwrap();
        if !state.closed && state.selected.as_deref() == Some(&item) {
            let ready = !result.is_null();
            state.cached = Some(Cached {
                item,
                retry_at,
                result: Arc::new(result),
            });
            if ready {
                signal.artwork_ready();
            }
            state.loading = false;
            return;
        }
        if let Some(next) = state
            .selected
            .as_ref()
            .filter(|next| !state.closed && state.cached(next).is_none())
        {
            item = next.clone();
        } else {
            state.loading = false;
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };

    const A: &str = "https://open.spotify.com/track/0000000000000000000001";
    const B: &str = "https://open.spotify.com/track/0000000000000000000002";

    #[test]
    fn failures_retry_after_twenty_seconds_then_share_the_positive_cache() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = attempts.clone();
        let art = FallbackArt::new(Arc::default(), move |_| {
            match counter.fetch_add(1, Ordering::Relaxed) {
                0 => Value::Null,
                _ => json!({"artwork":"image","artworkId":"id","publicArtworkUrl":"url"}),
            }
        });
        let read = |previous| art.read(Instant::now(), Some(A), previous);
        let settle = || {
            let worker = art.state.lock().unwrap().worker.take().unwrap();
            worker.join().unwrap();
        };
        let first_attempt = Instant::now();
        assert!(read(None).is_null());
        settle();
        for _ in 0..10 {
            assert!(read(None).is_null());
        }
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
        {
            let mut state = art.state.lock().unwrap();
            let cached = state.cached.as_mut().unwrap();
            assert!(cached.retry_at >= first_attempt + Duration::from_secs(20));
            cached.retry_at = Instant::now();
        }
        assert!(read(None).is_null());
        settle();
        assert_eq!(read(None)["artwork"], "image");
        assert_eq!(
            read(Some("id")),
            json!({"artworkId":"id","publicArtworkUrl":"url"})
        );
        assert_eq!(attempts.load(Ordering::Relaxed), 2);
        art.shutdown();
    }

    #[test]
    fn shutdown_waits_for_the_single_active_load_and_discards_pending_work() {
        let (started, loading) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let gate = Mutex::new(gate);
        let art = FallbackArt::new(Arc::default(), move |url| {
            started.send(url.to_owned()).unwrap();
            gate.lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(3))
                .unwrap();
            json!({"artworkId":"old"})
        });
        assert!(art.read(Instant::now(), Some(A), None).is_null());
        assert_eq!(loading.recv_timeout(Duration::from_secs(2)).unwrap(), A);
        assert!(art.read(Instant::now(), Some(B), None).is_null());
        thread::scope(|scope| {
            let closing = scope.spawn(|| art.shutdown());
            let deadline = Instant::now() + Duration::from_secs(2);
            while !art.state.lock().unwrap().closed {
                assert!(Instant::now() < deadline);
                thread::yield_now();
            }
            release.send(()).unwrap();
            closing.join().unwrap();
        });
        assert!(art.read(Instant::now(), Some(B), None).is_null());
        assert!(loading.try_recv().is_err());
        assert!(art.state.lock().unwrap().cached.is_none());
    }
}
