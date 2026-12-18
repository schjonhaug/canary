//! Background email queue. Callers add emails through an [`EmailQueue`]; one
//! worker sends them to Resend in rate-limited batches and retries failures.
//!
//! The queue lives in memory. An email that is still in it when the process
//! stops, or that uses up its retries, is lost, so a caller that must know an
//! email went out passes [`OnAccepted`] work and treats the email as unsent
//! until that work has run.

use crate::email_service::BatchEmailRequest;
use anyhow::{Result, anyhow};
use futures::future::BoxFuture;
use std::time::Duration;
use tokio::sync::mpsc;

/// Maximum emails per batch (Resend API limit)
const MAX_BATCH_SIZE: usize = 100;

/// Minimum delay between batch sends (500ms = 2 requests/second)
const BATCH_SEND_INTERVAL: Duration = Duration::from_millis(500);

/// Maximum retry attempts for failed batches
const MAX_RETRIES: u32 = 3;

/// Resend's batch sending endpoint
const RESEND_BATCH_URL: &str = "https://api.resend.com/emails/batch";

/// Work that runs once Resend has accepted an email, such as recording its
/// delivery. It never runs for an email that is lost on the way. It runs on
/// its own task, so it does not hold up the queue.
pub type OnAccepted = BoxFuture<'static, ()>;

/// A queued email with retry metadata
struct QueuedEmail {
    request: BatchEmailRequest,
    retry_count: u32,
    on_accepted: Option<OnAccepted>,
}

/// Adds emails to the background queue.
#[derive(Clone)]
pub struct EmailQueue {
    sender: mpsc::UnboundedSender<QueuedEmail>,
}

impl EmailQueue {
    /// Queues an email for background sending.
    ///
    /// Success only means the email is in the queue. `on_accepted` runs when
    /// Resend accepts it.
    pub fn queue(&self, email: BatchEmailRequest, on_accepted: Option<OnAccepted>) -> Result<()> {
        let queued = QueuedEmail {
            request: email,
            retry_count: 0,
            on_accepted,
        };

        self.sender
            .send(queued)
            .map_err(|e| anyhow!("Failed to queue email: {e}"))
    }
}

/// Configuration for the email queue
#[derive(Clone)]
pub struct EmailQueueConfig {
    pub resend_api_key: String,
    pub resend_from_email: String,
    pub resend_from_name: String,
    /// Where batches are posted: Resend, or a stand-in for it in tests.
    batch_url: String,
}

impl EmailQueueConfig {
    /// Resolves the Resend settings, or explains which one is missing.
    pub fn from_config(config: &crate::config::AppConfig) -> Result<Self> {
        let email = config.email();
        let resend_api_key = email
            .resend_api_key
            .as_ref()
            .map(|key| key.expose().to_string())
            .ok_or_else(|| anyhow!("RESEND_API_KEY environment variable not set"))?;
        let resend_from_email = email
            .resend_from_email
            .clone()
            .ok_or_else(|| anyhow!("RESEND_FROM_EMAIL environment variable not set"))?;
        let resend_from_name = email
            .resend_from_name
            .clone()
            .unwrap_or_else(|| "Canary Wallet".to_string());

        Ok(Self {
            resend_api_key,
            resend_from_email,
            resend_from_name,
            batch_url: RESEND_BATCH_URL.to_string(),
        })
    }
}

/// Starts the email queue worker and returns the queue it reads from.
///
/// Call it once, during application initialization: every call starts
/// another worker with its own queue and rate limit.
pub fn start_email_queue_worker(config: EmailQueueConfig) -> EmailQueue {
    // Create the channel
    let (sender, mut receiver) = mpsc::unbounded_channel();
    let queue = EmailQueue { sender };

    // The worker adds the emails it retries to its own queue
    let retry_queue = queue.clone();
    tokio::spawn(async move {
        println!("📧 Email queue worker started (rate limit: 2 requests/second)");

        let mut pending_emails = Vec::new();
        let mut last_send_time = tokio::time::Instant::now();

        loop {
            // Collect emails from the queue with a timeout
            // This allows us to send batches even if we don't reach MAX_BATCH_SIZE
            let timeout = tokio::time::sleep(Duration::from_millis(100));
            tokio::pin!(timeout);

            tokio::select! {
                Some(queued_email) = receiver.recv() => {
                    pending_emails.push(queued_email);

                    // If we've reached the batch size, send immediately (after rate limit)
                    if pending_emails.len() >= MAX_BATCH_SIZE {
                        send_batch_with_rate_limit(
                            &config,
                            &retry_queue,
                            &mut pending_emails,
                            &mut last_send_time,
                        ).await;
                    }
                }
                () = &mut timeout => {
                    // Timeout reached - send any pending emails
                    if !pending_emails.is_empty() {
                        send_batch_with_rate_limit(
                            &config,
                            &retry_queue,
                            &mut pending_emails,
                            &mut last_send_time,
                        ).await;
                    }
                }
            }
        }
    });

    queue
}

/// Send a batch of emails with rate limiting
async fn send_batch_with_rate_limit(
    config: &EmailQueueConfig,
    retry_queue: &EmailQueue,
    pending_emails: &mut Vec<QueuedEmail>,
    last_send_time: &mut tokio::time::Instant,
) {
    if pending_emails.is_empty() {
        return;
    }

    // Enforce rate limit: ensure at least BATCH_SEND_INTERVAL has passed
    let elapsed = last_send_time.elapsed();
    if elapsed < BATCH_SEND_INTERVAL {
        tokio::time::sleep(BATCH_SEND_INTERVAL.saturating_sub(elapsed)).await;
    }

    // Take up to MAX_BATCH_SIZE emails
    let batch_size = pending_emails.len().min(MAX_BATCH_SIZE);
    let batch: Vec<QueuedEmail> = pending_emails.drain(0..batch_size).collect();

    // Extract requests for sending
    let requests: Vec<BatchEmailRequest> = batch.iter().map(|q| q.request.clone()).collect();

    // Send the batch
    let outcome = send_batch_to_resend(config, &requests).await;
    let SettledBatch { accepted, retries } = settle_batch(batch, outcome);

    // Callers' work must not hold up the queue
    if !accepted.is_empty() {
        tokio::spawn(async move {
            for on_accepted in accepted {
                on_accepted.await;
            }
        });
    }

    for retry_email in retries {
        // Add exponential backoff delay before re-queuing
        let delay = Duration::from_millis(100 * (1 << retry_email.retry_count));
        let sender = retry_queue.sender.clone();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            if let Err(e) = sender.send(retry_email) {
                eprintln!("❌ Failed to re-queue email: {e}");
            }
        });
    }

    *last_send_time = tokio::time::Instant::now();
}

/// What became of a batch after a send attempt.
struct SettledBatch {
    /// The work to run for the emails Resend accepted.
    accepted: Vec<OnAccepted>,
    /// The emails to send again.
    retries: Vec<QueuedEmail>,
}

/// Settles a batch after a send attempt: collects the [`OnAccepted`] work of
/// each email Resend accepted, and the emails to send again.
///
/// An email that has used up its retries is dropped with its work unrun, so
/// whoever queued it still sees it as unsent.
fn settle_batch(batch: Vec<QueuedEmail>, outcome: Result<Vec<Result<String>>>) -> SettledBatch {
    let mut accepted = Vec::new();
    let mut retries = Vec::new();

    match outcome {
        Ok(results) => {
            let success_count = results.iter().filter(|r| r.is_ok()).count();
            let failure_count = results.len() - success_count;

            if failure_count > 0 {
                println!("📧 Sent batch: {success_count} succeeded, {failure_count} failed");
            }

            // Handle individual failures - retry if possible
            for (queued, result) in batch.into_iter().zip(results) {
                match result {
                    Ok(_) => accepted.extend(queued.on_accepted),
                    Err(e) => match next_attempt(queued) {
                        Some(retry_email) => {
                            eprintln!(
                                "⚠️  Retrying failed email (attempt {}/{}): {}",
                                retry_email.retry_count, MAX_RETRIES, e
                            );
                            retries.push(retry_email);
                        }
                        None => eprintln!("❌ Email failed after {MAX_RETRIES} retries: {e}"),
                    },
                }
            }
        }
        Err(e) => {
            eprintln!("❌ Failed to send email batch: {e}");

            // Re-queue all emails for retry if under retry limit
            retries.extend(batch.into_iter().filter_map(next_attempt));
        }
    }

    SettledBatch { accepted, retries }
}

/// The email with its retry counted, or `None` once it has used up its retries.
fn next_attempt(mut email: QueuedEmail) -> Option<QueuedEmail> {
    if email.retry_count >= MAX_RETRIES {
        return None;
    }
    email.retry_count += 1;
    Some(email)
}

/// Send a batch of emails to Resend API
async fn send_batch_to_resend(
    config: &EmailQueueConfig,
    emails: &[BatchEmailRequest],
) -> Result<Vec<Result<String>>> {
    if emails.is_empty() {
        return Ok(Vec::new());
    }

    let from = format!("{} <{}>", config.resend_from_name, config.resend_from_email);

    // Build batch payload as JSON array
    let batch_payload: Vec<serde_json::Value> = emails
        .iter()
        .map(|req| {
            serde_json::json!({
                "from": from,
                "to": [format!("{} <{}>", req.to_name, req.to_email)],
                "subject": req.subject,
                "html": req.html_body,
                "text": req.text_body
            })
        })
        .collect();

    // Use raw HTTP API for batch sending
    let client = reqwest::Client::new();
    let response = client
        .post(&config.batch_url)
        .header("Authorization", format!("Bearer {}", config.resend_api_key))
        .header("Content-Type", "application/json")
        .json(&batch_payload)
        .send()
        .await
        .map_err(|_| anyhow!("Email batch transport failed"))?;

    decode_batch_response(response, emails.len()).await
}

async fn decode_batch_response(
    response: reqwest::Response,
    email_count: usize,
) -> Result<Vec<Result<String>>> {
    let status = response.status();

    if status.is_success() {
        match response.json::<BatchSendResponse>().await {
            Ok(batch_response) => {
                // Map response IDs back to original order
                Ok((0..email_count)
                    .map(|idx| {
                        batch_response
                            .data
                            .get(idx)
                            .map(|email_data| email_data.id.clone())
                            .ok_or_else(|| {
                                anyhow!("Missing email ID in batch response at index {idx}")
                            })
                    })
                    .collect())
            }
            Err(_) => {
                // Failed to parse response - return error for all
                Err(anyhow!("Failed to parse email batch response"))
            }
        }
    } else {
        // Provider bodies may echo recipients, message content or credentials.
        // Retain only the HTTP status; callers log this error during retries.
        Err(anyhow!("Email batch rejected (HTTP {})", status.as_u16()))
    }
}

/// Response from Resend batch send API
#[derive(Debug, serde::Deserialize)]
struct BatchSendResponse {
    data: Vec<BatchEmailData>,
}

#[derive(Debug, serde::Deserialize)]
struct BatchEmailData {
    id: String,
}

/// Stands in for the worker in tests: the test decides whether Resend accepts
/// the emails that were queued.
#[cfg(test)]
pub(crate) struct ManualEmailWorker {
    receiver: mpsc::UnboundedReceiver<QueuedEmail>,
}

#[cfg(test)]
impl ManualEmailWorker {
    /// A queue that nothing sends from until the test plays the worker.
    pub(crate) fn new() -> (EmailQueue, Self) {
        let (sender, receiver) = mpsc::unbounded_channel();
        (EmailQueue { sender }, Self { receiver })
    }

    fn take_queued(&mut self) -> Vec<QueuedEmail> {
        std::iter::from_fn(|| self.receiver.try_recv().ok()).collect()
    }

    /// Sends the queued emails to a Resend that accepts them all, and runs
    /// their acceptance work. Returns how many there were.
    pub(crate) async fn accept_queued(&mut self) -> usize {
        let batch = self.take_queued();
        let count = batch.len();
        let ids = (0..count).map(|idx| Ok(format!("email-{idx}"))).collect();
        let settled = settle_batch(batch, Ok(ids));
        assert!(settled.retries.is_empty());
        for on_accepted in settled.accepted {
            on_accepted.await;
        }
        count
    }

    /// Sends the queued emails to a Resend that rejects every attempt, until
    /// the worker gives up on them. Returns how many there were.
    pub(crate) fn reject_queued(&mut self) -> usize {
        let mut batch = self.take_queued();
        let count = batch.len();
        while !batch.is_empty() {
            let settled = settle_batch(batch, Err(anyhow!("Email batch rejected (HTTP 500)")));
            assert!(settled.accepted.is_empty());
            batch = settled.retries;
        }
        count
    }

    /// Loses the queued emails, as when the process stops before the worker
    /// has sent them. Returns how many there were.
    pub(crate) fn lose_queued(&mut self) -> usize {
        self.take_queued().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use axum::{Json, Router};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn email() -> BatchEmailRequest {
        BatchEmailRequest {
            to_email: "owner@example.invalid".to_string(),
            to_name: String::new(),
            subject: "Subject".to_string(),
            html_body: "<p>Body</p>".to_string(),
            text_body: "Body".to_string(),
        }
    }

    /// Acceptance work that counts how often it ran.
    fn counting(accepted: &Arc<AtomicUsize>) -> OnAccepted {
        let accepted = accepted.clone();
        Box::pin(async move {
            accepted.fetch_add(1, Ordering::SeqCst);
        })
    }

    fn counted_email(accepted: &Arc<AtomicUsize>) -> QueuedEmail {
        QueuedEmail {
            request: email(),
            retry_count: 0,
            on_accepted: Some(counting(accepted)),
        }
    }

    async fn run(accepted: Vec<OnAccepted>) {
        for on_accepted in accepted {
            on_accepted.await;
        }
    }

    #[tokio::test]
    async fn acceptance_work_is_kept_only_for_the_emails_resend_accepted() {
        let first = Arc::new(AtomicUsize::new(0));
        let second = Arc::new(AtomicUsize::new(0));
        let batch = vec![counted_email(&first), counted_email(&second)];
        let results = vec![Ok("id".to_string()), Err(anyhow!("rejected"))];

        let settled = settle_batch(batch, Ok(results));
        run(settled.accepted).await;

        assert_eq!(first.load(Ordering::SeqCst), 1);
        assert_eq!(second.load(Ordering::SeqCst), 0);
        assert_eq!(settled.retries.len(), 1);
        assert_eq!(settled.retries[0].retry_count, 1);

        // Accepted on the retry, the second email reports it then.
        let settled = settle_batch(settled.retries, Ok(vec![Ok("id".to_string())]));
        assert!(settled.retries.is_empty());
        run(settled.accepted).await;
        assert_eq!(second.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn an_email_that_uses_up_its_retries_never_reports_acceptance() {
        for whole_batch_fails in [true, false] {
            let accepted = Arc::new(AtomicUsize::new(0));
            let mut batch = vec![counted_email(&accepted)];
            let mut attempts = 0;
            while !batch.is_empty() {
                attempts += 1;
                let outcome = if whole_batch_fails {
                    Err(anyhow!("Email batch transport failed"))
                } else {
                    Ok(vec![Err(anyhow!("rejected"))])
                };
                let settled = settle_batch(batch, outcome);
                assert!(settled.accepted.is_empty());
                batch = settled.retries;
            }

            assert_eq!(attempts, MAX_RETRIES + 1);
        }
    }

    /// Stands in for Resend's batch endpoint: counts the batches it gets, and
    /// rejects them while `failing` is set.
    #[derive(Clone, Default)]
    struct FakeResend {
        failing: Arc<AtomicBool>,
        batches: Arc<AtomicUsize>,
    }

    async fn receive_batch(
        State(resend): State<FakeResend>,
        Json(emails): Json<Vec<serde_json::Value>>,
    ) -> Response {
        let failing = resend.failing.load(Ordering::SeqCst);
        resend.batches.fetch_add(1, Ordering::SeqCst);
        if failing {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        let ids: Vec<_> = (0..emails.len())
            .map(|idx| serde_json::json!({ "id": format!("email-{idx}") }))
            .collect();
        Json(serde_json::json!({ "data": ids })).into_response()
    }

    /// Starts the real worker in front of the stand-in.
    async fn start_worker(resend: &FakeResend) -> EmailQueue {
        let app = Router::new()
            .route("/emails/batch", post(receive_batch))
            .with_state(resend.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        start_email_queue_worker(EmailQueueConfig {
            resend_api_key: "test-key".to_string(),
            resend_from_email: "canary@example.invalid".to_string(),
            resend_from_name: "Canary Wallet".to_string(),
            batch_url: format!("http://{address}/emails/batch"),
        })
    }

    async fn wait_until_at_least(count: &AtomicUsize, expected: usize) {
        let reached = async {
            while count.load(Ordering::SeqCst) < expected {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(30), reached)
            .await
            .expect("the email queue worker made no progress");
    }

    #[tokio::test]
    async fn the_worker_reports_acceptance_only_once_resend_accepts_the_email() {
        let resend = FakeResend::default();
        resend.failing.store(true, Ordering::SeqCst);
        let queue = start_worker(&resend).await;
        let attempts = MAX_RETRIES as usize + 1;

        // Queued without error, then rejected on every attempt: the worker
        // gives up on the email.
        let lost = Arc::new(AtomicUsize::new(0));
        queue.queue(email(), Some(counting(&lost))).unwrap();
        wait_until_at_least(&resend.batches, attempts).await;

        // Resend is back. The next email is accepted and reports it; the
        // first one is gone and never does.
        resend.failing.store(false, Ordering::SeqCst);
        let sent = Arc::new(AtomicUsize::new(0));
        queue.queue(email(), Some(counting(&sent))).unwrap();
        wait_until_at_least(&sent, 1).await;

        assert_eq!(lost.load(Ordering::SeqCst), 0);
        assert_eq!(sent.load(Ordering::SeqCst), 1);
        assert_eq!(resend.batches.load(Ordering::SeqCst), attempts + 1);
    }

    #[tokio::test]
    async fn batch_errors_do_not_expose_provider_response_content() {
        let sensitive = "private@example.invalid https://example.invalid/reset?token=secret";
        for status in [400, 401, 429, 500, 200] {
            let response = axum::http::Response::builder()
                .status(status)
                .body(sensitive)
                .unwrap();
            let error = decode_batch_response(response.into(), 1).await.unwrap_err();
            let rendered = format!("{error:#} {error:?}");
            assert!(!rendered.contains("private@example.invalid"));
            assert!(!rendered.contains("token=secret"));
            if status != 200 {
                assert!(rendered.contains(&format!("HTTP {status}")));
            }
        }
    }

    #[tokio::test]
    async fn batch_success_preserves_order_and_missing_id_failures() {
        let response = axum::http::Response::builder()
            .status(200)
            .body(r#"{"data":[{"id":"first"},{"id":"second"}]}"#)
            .unwrap();
        let results = decode_batch_response(response.into(), 3).await.unwrap();
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].as_ref().unwrap(), "first");
        assert_eq!(results[1].as_ref().unwrap(), "second");
        assert!(results[2].is_err());
    }
}
