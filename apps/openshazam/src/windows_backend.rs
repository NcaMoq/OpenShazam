use crate::recognition::{
    self, NativeContextState, ProgressiveCaptureMode, WindowsProgressiveControl,
};
use openshazam_controller::{
    EventEmitter, RecognitionBackend, RecognitionContext, RecognitionErrorKind,
    RecognitionEventKind, RecognitionMode, SessionEndReason, SessionId,
};
use shazam_http_lab::NativeTaggingRequestContext;
use shazam_progressive::NativeTaggingType;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
};

const AUTO_RETRY_BACKOFF_SECONDS: [u64; 4] = [5, 15, 30, 60];

fn auto_retry_delay(failure_index: usize) -> std::time::Duration {
    let index = failure_index.min(AUTO_RETRY_BACKOFF_SECONDS.len() - 1);
    std::time::Duration::from_secs(AUTO_RETRY_BACKOFF_SECONDS[index])
}

fn auto_retry_allowed(
    mode: RecognitionMode,
    stop_requested: bool,
    cancelled: bool,
    shutting_down: bool,
) -> bool {
    mode == RecognitionMode::Auto && !stop_requested && !cancelled && !shutting_down
}

fn wait_for_auto_retry(
    delay: std::time::Duration,
    stop_requested: &AtomicBool,
    cancelled: &AtomicBool,
    shutting_down: &AtomicBool,
) -> bool {
    let started = std::time::Instant::now();
    loop {
        if !auto_retry_allowed(
            RecognitionMode::Auto,
            stop_requested.load(Ordering::Acquire),
            cancelled.load(Ordering::Acquire),
            shutting_down.load(Ordering::Acquire),
        ) {
            return false;
        }
        let Some(remaining) = delay.checked_sub(started.elapsed()) else {
            return true;
        };
        thread::sleep(remaining.min(std::time::Duration::from_millis(100)));
    }
}

fn requested_end_reason(
    stop_requested: bool,
    cancelled: bool,
    shutting_down: bool,
) -> SessionEndReason {
    if shutting_down {
        SessionEndReason::Shutdown
    } else if cancelled {
        SessionEndReason::Cancelled
    } else if stop_requested {
        SessionEndReason::Stopped
    } else {
        SessionEndReason::Failed
    }
}

struct SessionWorker {
    cancelled: Arc<AtomicBool>,
    stop_requested: Arc<AtomicBool>,
    accepted_control: Arc<std::sync::atomic::AtomicU8>,
    shutting_down: Arc<AtomicBool>,
    context: NativeContextState,
    mode: RecognitionMode,
    worker: JoinHandle<()>,
}

/// Windows loopback backend backed by the same capture, ProgressiveSession,
/// Config, and HTTP submission path used by the `recognize-loopback` CLI.
///
/// A GUI host can pass it directly to the typed controller API:
///
/// ```no_run
/// use openshazam::{WindowsRecognitionBackend};
/// use openshazam_controller::ApplicationController;
///
/// let controller = ApplicationController::spawn(
///     WindowsRecognitionBackend::new(),
///     16,
///     64,
/// )?;
/// let ticket = controller.commands.start_manual().expect("manual command was accepted");
/// // Poll controller.events for SignatureReady, RequestStarted,
/// // ManualUiEvent and SessionEnded; inspect ticket.command_id for startup.
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// Each session runs on one named worker so WASAPI and its COM objects are
/// initialized, used, and dropped on the same thread. HTTP requests continue
/// on the existing per-attempt workers. Controller command methods only set
/// atomics and return; `shutdown` performs joins on the controller worker.
pub struct WindowsRecognitionBackend {
    device_id: Option<String>,
    sessions: HashMap<SessionId, SessionWorker>,
    faulted: Arc<AtomicBool>,
}

impl WindowsRecognitionBackend {
    /// Uses the current default Windows playback endpoint for loopback capture.
    pub fn new() -> Self {
        Self {
            device_id: None,
            sessions: HashMap::new(),
            faulted: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Uses a previously enumerated Windows render-device ID.
    pub fn with_device_id(device_id: impl Into<String>) -> Self {
        Self {
            device_id: Some(device_id.into()),
            sessions: HashMap::new(),
            faulted: Arc::new(AtomicBool::new(false)),
        }
    }

    fn reap_prior_sessions(&mut self) -> Result<(), String> {
        let prior = std::mem::take(&mut self.sessions);
        let mut panicked = false;
        for (_, session) in prior {
            if session.worker.join().is_err() {
                panicked = true;
            }
        }
        if panicked {
            self.faulted.store(true, Ordering::Release);
            return Err("previous Windows recognition worker panicked; backend is faulted".into());
        }
        Ok(())
    }
}

impl Default for WindowsRecognitionBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl RecognitionBackend for WindowsRecognitionBackend {
    fn start(
        &mut self,
        session_id: SessionId,
        mode: RecognitionMode,
        context: Option<RecognitionContext>,
        events: EventEmitter,
    ) -> Result<(), String> {
        self.reap_prior_sessions()?;
        if self.faulted.load(Ordering::Acquire) {
            return Err(
                "Windows recognition backend is faulted after an incomplete worker cleanup".into(),
            );
        }
        let request_context = match (mode, context) {
            (RecognitionMode::Manual, _) => None,
            (RecognitionMode::Auto, Some(RecognitionContext::Foreground)) => {
                Some(NativeTaggingRequestContext::Foreground)
            }
            (RecognitionMode::Auto, Some(RecognitionContext::Background)) => {
                Some(NativeTaggingRequestContext::Background)
            }
            (RecognitionMode::Auto, None) => {
                return Err("Auto recognition requires a foreground/background context".into())
            }
        };
        let tagging_type = match mode {
            RecognitionMode::Manual => NativeTaggingType::Manual,
            RecognitionMode::Auto => NativeTaggingType::Auto,
        };
        let context_state = NativeContextState::new(request_context);
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop_requested = Arc::new(AtomicBool::new(false));
        let accepted_control = Arc::new(std::sync::atomic::AtomicU8::new(0));
        let shutting_down = Arc::new(AtomicBool::new(false));
        let config_generation = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let config_fetching = Arc::new(AtomicBool::new(false));
        let cleanup_failed = Arc::new(AtomicBool::new(false));
        let run_cancelled = Arc::clone(&cancelled);
        let run_stop_requested = Arc::clone(&stop_requested);
        let run_accepted_control = Arc::clone(&accepted_control);
        let run_shutting_down = Arc::clone(&shutting_down);
        let run_config_generation = Arc::clone(&config_generation);
        let run_config_fetching = Arc::clone(&config_fetching);
        let run_cleanup_failed = Arc::clone(&cleanup_failed);
        let run_faulted = Arc::clone(&self.faulted);
        let run_context = context_state.clone();
        let device_id = self.device_id.clone();
        let worker_events = events.clone();
        let worker = thread::Builder::new()
            .name(format!("openshazam-wasapi-{}", session_id.0))
            .spawn(move || {
                let mut failure_index = 0usize;
                let reason = loop {
                    let control = WindowsProgressiveControl {
                        cancelled: run_cancelled.clone(),
                        stop_requested: run_stop_requested.clone(),
                        config_generation: run_config_generation.clone(),
                        config_fetching: run_config_fetching.clone(),
                        accepted_control: run_accepted_control.clone(),
                        cleanup_failed: run_cleanup_failed.clone(),
                        manual_trigger_receiver: if mode == RecognitionMode::Manual {
                            let (sender, receiver) = std::sync::mpsc::channel();
                            let _ = sender.send(recognition::ManualTriggerSignal::Enter);
                            Some(receiver)
                        } else {
                            None
                        },
                        events: Some((session_id, mode, worker_events.clone())),
                    };
                    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        recognition::recognize_loopback_progressive_controlled(
                            device_id.as_deref(),
                            ProgressiveCaptureMode {
                                tagging_type,
                                request_context,
                            },
                            run_context.clone(),
                            false,
                            control,
                        )
                    }));
                    let failure = match run {
                        Ok(Ok(reason)) if reason != SessionEndReason::Failed => break reason,
                        Ok(Ok(SessionEndReason::Failed)) => Some((
                            RecognitionErrorKind::Internal,
                            if mode == RecognitionMode::Auto {
                                "Auto recognition failed and will retry".to_owned()
                            } else {
                                "Recognition session failed".to_owned()
                            },
                        )),
                        Ok(Ok(reason)) => break reason,
                        Ok(Err(error))
                            if error.is::<recognition::DefaultPlaybackDeviceChanged>() =>
                        {
                            continue;
                        }
                        Ok(Err(error)) => {
                            let error_kind = error
                                .downcast_ref::<shazam_http_lab::Error>()
                                .map(|error| match error {
                                    shazam_http_lab::Error::Offline(_) => {
                                        RecognitionErrorKind::Offline
                                    }
                                    shazam_http_lab::Error::NetworkFailure(_)
                                    | shazam_http_lab::Error::Transport(_) => {
                                        RecognitionErrorKind::Transport
                                    }
                                    _ => RecognitionErrorKind::Internal,
                                })
                                .unwrap_or_else(|| {
                                    if run_config_fetching.load(Ordering::Acquire) {
                                        RecognitionErrorKind::Configuration
                                    } else {
                                        RecognitionErrorKind::Capture
                                    }
                                });
                            if run_cleanup_failed.load(Ordering::Acquire) {
                                run_faulted.store(true, Ordering::Release);
                            }
                            let message = if run_cleanup_failed.load(Ordering::Acquire) {
                                format!("{error}; recognition worker cleanup was incomplete")
                            } else {
                                error.to_string()
                            };
                            Some((error_kind, message))
                        }
                        Err(payload) => {
                            run_faulted.store(true, Ordering::Release);
                            let panic_message = payload
                                .downcast_ref::<&str>()
                                .copied()
                                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                                .unwrap_or("recognition worker panicked");
                            let cleanup_note = if run_cleanup_failed.load(Ordering::Acquire) {
                                "; an HTTP worker also failed during cleanup"
                            } else {
                                "; capture resources unwound on their owner thread"
                            };
                            let _ = worker_events.emit(
                                Some(session_id),
                                Some(mode),
                                RecognitionEventKind::RecognitionError {
                                    kind: RecognitionErrorKind::Internal,
                                    message: format!("{panic_message}{cleanup_note}"),
                                },
                            );
                            break SessionEndReason::Failed;
                        }
                    };
                    let Some((kind, message)) = failure else {
                        continue;
                    };
                    let should_retry = !run_cleanup_failed.load(Ordering::Acquire)
                        && auto_retry_allowed(
                            mode,
                            run_stop_requested.load(Ordering::Acquire),
                            run_cancelled.load(Ordering::Acquire),
                            run_shutting_down.load(Ordering::Acquire),
                        );
                    let _ = worker_events.emit(
                        Some(session_id),
                        Some(mode),
                        RecognitionEventKind::RecognitionError { kind, message },
                    );
                    if !should_retry {
                        break requested_end_reason(
                            run_stop_requested.load(Ordering::Acquire),
                            run_cancelled.load(Ordering::Acquire),
                            run_shutting_down.load(Ordering::Acquire),
                        );
                    }
                    let delay = auto_retry_delay(failure_index);
                    failure_index = failure_index.saturating_add(1);
                    if !wait_for_auto_retry(
                        delay,
                        &run_stop_requested,
                        &run_cancelled,
                        &run_shutting_down,
                    ) {
                        break requested_end_reason(
                            run_stop_requested.load(Ordering::Acquire),
                            run_cancelled.load(Ordering::Acquire),
                            run_shutting_down.load(Ordering::Acquire),
                        );
                    }
                };
                let generation = run_config_generation.load(Ordering::Acquire);
                let finished_events = if generation == 0 {
                    worker_events
                } else {
                    worker_events.with_config_generation(generation)
                };
                let _ = finished_events.finish(reason);
            })
            .map_err(|error| format!("could not start Windows recognition worker: {error}"))?;
        self.sessions.insert(
            session_id,
            SessionWorker {
                cancelled,
                stop_requested,
                accepted_control,
                shutting_down,
                context: context_state,
                mode,
                worker,
            },
        );
        Ok(())
    }

    fn stop(&mut self, session_id: SessionId) -> Result<(), String> {
        let session = self
            .sessions
            .get(&session_id)
            .ok_or_else(|| format!("no Windows recognition worker for {session_id:?}"))?;
        session.stop_requested.store(true, Ordering::Release);
        let _ =
            session
                .accepted_control
                .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire);
        Ok(())
    }

    fn cancel(&mut self, session_id: SessionId) -> Result<(), String> {
        let session = self
            .sessions
            .get(&session_id)
            .ok_or_else(|| format!("no Windows recognition worker for {session_id:?}"))?;
        session.cancelled.store(true, Ordering::Release);
        let _ =
            session
                .accepted_control
                .compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire);
        Ok(())
    }

    fn set_context(
        &mut self,
        session_id: SessionId,
        context: RecognitionContext,
    ) -> Result<(), String> {
        let session = self
            .sessions
            .get(&session_id)
            .filter(|session| session.mode == RecognitionMode::Auto)
            .ok_or_else(|| format!("no Auto recognition worker for {session_id:?}"))?;
        session.context.set(match context {
            RecognitionContext::Foreground => NativeTaggingRequestContext::Foreground,
            RecognitionContext::Background => NativeTaggingRequestContext::Background,
        });
        Ok(())
    }

    fn shutdown(&mut self) -> Result<(), String> {
        let sessions = std::mem::take(&mut self.sessions);
        for session in sessions.values() {
            session.shutting_down.store(true, Ordering::Release);
            session.cancelled.store(true, Ordering::Release);
            let _ = session.accepted_control.compare_exchange(
                0,
                3,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
        let mut panicked = false;
        for (_, session) in sessions {
            if session.worker.join().is_err() {
                panicked = true;
            }
        }
        if panicked {
            self.faulted.store(true, Ordering::Release);
            return Err(
                "Windows recognition worker panicked during shutdown; backend is faulted".into(),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{auto_retry_allowed, auto_retry_delay, requested_end_reason, wait_for_auto_retry};
    use openshazam_controller::{RecognitionMode, SessionEndReason};
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use std::time::Duration;

    #[test]
    fn auto_reconnect_backoff_is_five_fifteen_thirty_then_sixty_seconds() {
        assert_eq!(auto_retry_delay(0), Duration::from_secs(5));
        assert_eq!(auto_retry_delay(1), Duration::from_secs(15));
        assert_eq!(auto_retry_delay(2), Duration::from_secs(30));
        assert_eq!(auto_retry_delay(3), Duration::from_secs(60));
        assert_eq!(auto_retry_delay(4), Duration::from_secs(60));
        assert_eq!(auto_retry_delay(100), Duration::from_secs(60));
    }

    #[test]
    fn auto_reconnect_stops_for_user_stop_cancel_and_shutdown() {
        assert!(auto_retry_allowed(
            RecognitionMode::Auto,
            false,
            false,
            false
        ));
        assert!(!auto_retry_allowed(
            RecognitionMode::Manual,
            false,
            false,
            false
        ));
        assert!(!auto_retry_allowed(
            RecognitionMode::Auto,
            true,
            false,
            false
        ));
        assert!(!auto_retry_allowed(
            RecognitionMode::Auto,
            false,
            true,
            false
        ));
        assert!(!auto_retry_allowed(
            RecognitionMode::Auto,
            false,
            false,
            true
        ));
        assert_eq!(
            requested_end_reason(true, false, false),
            SessionEndReason::Stopped
        );
        assert_eq!(
            requested_end_reason(false, true, false),
            SessionEndReason::Cancelled
        );
        assert_eq!(
            requested_end_reason(false, false, true),
            SessionEndReason::Shutdown
        );
    }

    #[test]
    fn auto_reconnect_wait_is_interrupted_by_stop_cancel_and_shutdown() {
        for signal in 0..3 {
            let stop_requested = Arc::new(AtomicBool::new(false));
            let cancelled = Arc::new(AtomicBool::new(false));
            let shutting_down = Arc::new(AtomicBool::new(false));
            let signal_stop = Arc::clone(&stop_requested);
            let signal_cancel = Arc::clone(&cancelled);
            let signal_shutdown = Arc::clone(&shutting_down);
            let signal_thread = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(25));
                match signal {
                    0 => signal_stop.store(true, Ordering::Release),
                    1 => signal_cancel.store(true, Ordering::Release),
                    _ => signal_shutdown.store(true, Ordering::Release),
                }
            });

            let started_at = std::time::Instant::now();
            let resumed = wait_for_auto_retry(
                Duration::from_secs(5),
                &stop_requested,
                &cancelled,
                &shutting_down,
            );

            signal_thread.join().expect("signal thread should finish");
            assert!(!resumed, "retry wait must not expire after cancellation");
            assert!(
                started_at.elapsed() < Duration::from_millis(500),
                "retry wait should respond promptly to cancellation"
            );
        }
    }
}
