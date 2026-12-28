//! What is said and recorded of an agent's start that takes long or fails,
//! wherever it was asked for.

use agent_interface_roster::lifecycle::Outcome;
use gpui::{Context, Task};
use std::time::{Duration, Instant};

/// How long a start goes unanswered before its line says that it goes on.
const STILL: Duration = Duration::from_secs(10);

/// The line of the start of `name` that is still unanswered.
pub(in crate::desktop) fn still_starting(name: &str, resume: bool) -> String {
    let starting = if resume { "resuming" } else { "starting" };
    format!("Still {starting} {name}. This can take a few minutes.")
}

/// Do `then` once a start has gone unanswered for long. Whoever waits for the
/// answer holds the task, and drops it with the answer.
pub(in crate::desktop) fn when_slow<V: 'static>(
    cx: &mut Context<V>,
    then: impl FnOnce(&mut V, &mut Context<V>) + 'static,
) -> Task<()> {
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(STILL).await;
        let _ = this.update(cx, then);
    })
}

/// Record a start that was refused or could not be confirmed: where it was
/// `asked` for and how long it took. Never the reason, which can hold paths.
pub(in crate::desktop) fn record(asked: &'static str, since: Instant, outcome: &Outcome) {
    let went = match outcome {
        Outcome::Accepted(_) | Outcome::AlreadyRunning => return,
        Outcome::Refused(_) | Outcome::RegistrationChanged(_) => "refused",
        Outcome::Unknown => "unconfirmed",
    };
    let seconds = since.elapsed().as_secs();
    tracing::warn!(
        event = "agent_start_failed",
        asked,
        went,
        seconds,
        "An agent's start did not succeed"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{self, Write},
        sync::{Arc, Mutex},
    };

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl Write for Log {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn only_a_failed_start_is_recorded_and_never_its_reason() {
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let now = Instant::now();
            record("menu", now, &Outcome::Accepted("Starting…".into()));
            record("menu", now, &Outcome::AlreadyRunning);
            record("card", now, &Outcome::Refused("No /srv/work.".into()));
            record("terminal", now, &Outcome::Unknown);
        });
        let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        let lines: Vec<_> = log.lines().collect();
        assert_eq!(lines.len(), 2, "{log}");
        assert!(lines[0].contains(r#"asked="card" went="refused""#), "{log}");
        assert!(lines[1].contains(r#"asked="terminal" went="unconfirmed""#));
        assert!(!log.contains("/srv"), "{log}");
    }
}
