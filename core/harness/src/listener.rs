use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};
use std::thread::JoinHandle;

use libhue::{HueClient, HueError, RetryPolicy};

use crate::actions::StoreAction;
use crate::state::{ListenerStatus, SeedStatus};
use crate::store::Store;

struct CancelState {
    cancelled: bool,
    waker: Option<Waker>,
}

pub struct CancellationToken {
    state: Mutex<CancelState>,
}

impl CancellationToken {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(CancelState {
                cancelled: false,
                waker: None,
            }),
        }
    }

    pub fn cancel(&self) {
        let waker = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.cancelled = true;
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .cancelled
    }

    pub async fn cancelled(&self) {
        std::future::poll_fn(|context| {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.cancelled {
                Poll::Ready(())
            } else {
                state.waker = Some(context.waker().clone());
                Poll::Pending
            }
        })
        .await
    }
}

async fn cancel_or<T>(cancel: &CancellationToken, future: impl Future<Output = T>) -> Option<T> {
    let mut cancel = pin!(cancel.cancelled());
    let mut future = pin!(future);
    std::future::poll_fn(|context| {
        if cancel.as_mut().poll(context).is_ready() {
            return Poll::Ready(None);
        }
        future.as_mut().poll(context).map(Some)
    })
    .await
}

fn sleep_backoff(
    runtime: &tokio::runtime::Runtime,
    cancel: &CancellationToken,
    policy: &RetryPolicy,
    attempt: u32,
) -> bool {
    let delay = policy.delay_for_attempt(attempt.saturating_add(1));
    if delay.is_zero() {
        std::thread::yield_now();
        return !cancel.is_cancelled();
    }
    runtime
        .block_on(cancel_or(cancel, async {
            tokio::time::sleep(delay).await
        }))
        .is_some()
}

fn mark_disconnected(store: &Store) {
    if store.select(|state| state.listener_status()) != ListenerStatus::Disconnected {
        let _ = store.dispatch(StoreAction::ListenerDisconnected);
    }
}

pub struct SseListenerHandle {
    cancel: Arc<CancellationToken>,
    join: Option<JoinHandle<()>>,
}

impl SseListenerHandle {
    pub fn spawn(
        store: Store,
        client: HueClient,
        reconnect: RetryPolicy,
    ) -> Result<Self, HueError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| {
                HueError::config(format!("failed to build SSE listener runtime: {error}"))
            })?;
        let cancel = Arc::new(CancellationToken::new());
        let cancel_for_thread = cancel.clone();
        let join = std::thread::Builder::new()
            .name("hue-sse-listener".to_owned())
            .spawn(move || {
                let mut attempt = 0_u32;
                let mut needs_reseed = false;
                while !cancel_for_thread.is_cancelled() {
                    if needs_reseed {
                        let _ = store.dispatch(StoreAction::SeedStarted);
                        if matches!(store.state().seed_status(), SeedStatus::Ready) {
                            needs_reseed = false;
                        } else {
                            if !sleep_backoff(
                                &runtime,
                                &cancel_for_thread,
                                &reconnect,
                                attempt,
                            ) {
                                break;
                            }
                            attempt = attempt.saturating_add(1);
                            continue;
                        }
                    }
                    let stream = match runtime.block_on(cancel_or(
                        &cancel_for_thread,
                        client.event_stream(),
                    )) {
                        None => break,
                        Some(Ok(stream)) => stream,
                        Some(Err(_)) => {
                            mark_disconnected(&store);
                            if !sleep_backoff(
                                &runtime,
                                &cancel_for_thread,
                                &reconnect,
                                attempt,
                            ) {
                                break;
                            }
                            attempt = attempt.saturating_add(1);
                            continue;
                        }
                    };
                    attempt = 0;
                    let _ = store.dispatch(StoreAction::ListenerConnected);
                    let mut stream = stream;
                    loop {
                        match runtime.block_on(cancel_or(
                            &cancel_for_thread,
                            stream.next_batch(),
                        )) {
                            None => break,
                            Some(Ok(Some(batch))) => {
                                let messages = batch.into_messages();
                                if !messages.is_empty() {
                                    let _ = store.dispatch(StoreAction::EventReceived {
                                        messages,
                                    });
                                }
                            }
                            Some(Ok(None)) => break,
                            Some(Err(_)) => break,
                        }
                    }
                    mark_disconnected(&store);
                    if cancel_for_thread.is_cancelled() {
                        break;
                    }
                    needs_reseed = true;
                    if !sleep_backoff(&runtime, &cancel_for_thread, &reconnect, attempt) {
                        break;
                    }
                    attempt = attempt.saturating_add(1);
                }
            })
            .map_err(|error| {
                HueError::config(format!("failed to spawn SSE listener thread: {error}"))
            })?;
        Ok(Self {
            cancel,
            join: Some(join),
        })
    }

    fn stop(&mut self) -> Result<(), HueError> {
        self.cancel.cancel();
        if let Some(join) = self.join.take() {
            join.join()
                .map_err(|_| HueError::protocol("SSE listener thread panicked"))?;
        }
        Ok(())
    }

    pub fn shutdown(mut self) -> Result<(), HueError> {
        self.stop()
    }
}

impl Drop for SseListenerHandle {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
