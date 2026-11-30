//! What a connection saw on its byte streams, for timeout reports.
//!
//! With the `timeout-diagnosis` feature a request that gets no answer in time
//! says whether its line reached the plugin (queued, being written, written and
//! flushed), what was last read from the plugin's output and when. Without the
//! feature every type here is empty and every call compiles to nothing, so slim
//! builds pay no size for it.

#[cfg(feature = "timeout-diagnosis")]
mod imp {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    /// How many of the last bytes read from the plugin are kept.
    const STDOUT_TAIL_BYTES: usize = 160;

    const QUEUED: u8 = 0;
    const WRITING: u8 = 1;
    const FLUSHED: u8 = 2;
    const FAILED: u8 = 3;

    /// Byte stream activity of one connection.
    pub(crate) struct IoTrace {
        started: Instant,
        read: Mutex<ReadTail>,
    }

    #[derive(Default)]
    struct ReadTail {
        total: u64,
        last: VecDeque<u8>,
        last_at_ms: u64,
    }

    impl Default for IoTrace {
        fn default() -> Self {
            Self { started: Instant::now(), read: Mutex::new(ReadTail::default()) }
        }
    }

    impl IoTrace {
        fn elapsed_ms(&self) -> u64 {
            u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
        }

        /// Bytes the reader took from the plugin's output.
        pub(crate) fn on_read(&self, bytes: &[u8]) {
            let now = self.elapsed_ms();
            if let Ok(mut tail) = self.read.lock() {
                tail.total = tail.total.saturating_add(bytes.len() as u64);
                let start = bytes.len().saturating_sub(STDOUT_TAIL_BYTES);
                tail.last.extend(bytes.get(start..).unwrap_or_default());
                while tail.last.len() > STDOUT_TAIL_BYTES {
                    tail.last.pop_front();
                }
                tail.last_at_ms = now;
            }
        }

        /// Request `id`'s write state (`mark`, `None` when it was never sent) and
        /// what was read from the plugin.
        pub(crate) fn describe(&self, id: &str, mark: Option<&WriteMark>) -> String {
            let now = self.elapsed_ms();
            let request = match mark.and_then(|m| m.0.as_ref()) {
                None => format!("request `{id}` was not sent"),
                Some(m) => {
                    let ago = now.saturating_sub(m.since_ms.load(Ordering::SeqCst));
                    match m.state.load(Ordering::SeqCst) {
                        QUEUED => format!("request `{id}` still queued, not written"),
                        WRITING => format!("request `{id}` still being written to the plugin's input ({ago} ms)"),
                        FLUSHED => format!("request `{id}` written and flushed {ago} ms ago"),
                        _ => format!("request `{id}` failed to write"),
                    }
                }
            };
            let output = match self.read.lock() {
                Ok(tail) if tail.total == 0 => format!("nothing read from the plugin's output in {now} ms"),
                Ok(tail) => {
                    let last: Vec<u8> = tail.last.iter().copied().collect();
                    let newline = if last.ends_with(b"\n") { "" } else { ", no newline after it" };
                    format!(
                        "{} bytes read from the plugin's output, the last {} ms ago: {:?}{newline}",
                        tail.total,
                        now.saturating_sub(tail.last_at_ms),
                        String::from_utf8_lossy(&last),
                    )
                }
                Err(_) => String::new(),
            };
            format!("{request}; {output}")
        }
    }

    /// The write state of one outgoing line, shared by the caller waiting for
    /// its answer and the writer task.
    #[derive(Clone)]
    pub(crate) struct WriteMark(Option<Arc<Mark>>);

    struct Mark {
        state: AtomicU8,
        since_ms: AtomicU64,
    }

    impl WriteMark {
        /// A line nobody waits for (a notification).
        pub(crate) fn untracked() -> Self {
            Self(None)
        }

        pub(crate) fn tracked() -> Self {
            Self(Some(Arc::new(Mark { state: AtomicU8::new(QUEUED), since_ms: AtomicU64::new(0) })))
        }

        fn set(&self, trace: &IoTrace, state: u8) {
            if let Some(m) = &self.0 {
                m.since_ms.store(trace.elapsed_ms(), Ordering::SeqCst);
                m.state.store(state, Ordering::SeqCst);
            }
        }

        pub(crate) fn writing(&self, trace: &IoTrace) {
            self.set(trace, WRITING);
        }

        pub(crate) fn flushed(&self, trace: &IoTrace) {
            self.set(trace, FLUSHED);
        }

        pub(crate) fn failed(&self, trace: &IoTrace) {
            self.set(trace, FAILED);
        }
    }
}

#[cfg(not(feature = "timeout-diagnosis"))]
mod imp {
    /// Byte stream activity of one connection (not recorded in this build).
    #[derive(Default)]
    pub(crate) struct IoTrace;

    impl IoTrace {
        #[inline(always)]
        pub(crate) fn on_read(&self, _bytes: &[u8]) {}
    }

    /// The write state of one outgoing line (not recorded in this build).
    #[derive(Clone)]
    pub(crate) struct WriteMark;

    impl WriteMark {
        #[inline(always)]
        pub(crate) fn untracked() -> Self {
            Self
        }

        #[inline(always)]
        pub(crate) fn tracked() -> Self {
            Self
        }

        #[inline(always)]
        pub(crate) fn writing(&self, _trace: &IoTrace) {}

        #[inline(always)]
        pub(crate) fn flushed(&self, _trace: &IoTrace) {}

        #[inline(always)]
        pub(crate) fn failed(&self, _trace: &IoTrace) {}
    }
}

pub(crate) use imp::{IoTrace, WriteMark};
