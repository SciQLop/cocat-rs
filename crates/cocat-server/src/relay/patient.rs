//! Downloading from a provider that limits how fast it is asked, or drops a connection now
//! and then: a passing failure waits and asks again, so one bad minute does not fail a run.
//! A host that refuses or never answers the connection is down, not busy, and is not asked
//! again. A file kept with its version is downloaded again only when the source has changed it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use reqwest::StatusCode;
use reqwest::header::{ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED, RETRY_AFTER};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// How many times a request is sent before a passing failure fails the run.
const ATTEMPTS: u32 = 6;
/// How many files in a row a host fails to give before a run asks it for no more.
const FAILURES: u32 = 3;
/// The longest pause between two tries, whatever the provider's `Retry-After` asks: six
/// tries then end within half an hour.
const MAX_WAIT: Duration = Duration::from_secs(300);
/// The largest answer read: the biggest list today (LASCO, ~20 MB) with ample room, and a
/// bound on what a misbehaving provider can make the server hold.
const MAX_BODY: usize = 512 * 1024 * 1024;

/// What one try gave: the answer (or a lasting refusal), or a passing failure.
enum Try {
    Done(Result<Answer, Failure>),
    Again {
        error: String,
        wait: Option<Duration>,
    },
}

/// Why a file was not had, and whether its host answered all the same: a refusal is an answer.
#[derive(Debug)]
struct Failure {
    error: String,
    answered: bool,
}

impl From<Failure> for String {
    fn from(failure: Failure) -> Self {
        failure.error
    }
}

/// How many files in a row each host has failed to give during a run. A host that fails has
/// had every try once: its next files are asked for once each, and after `FAILURES` in a row
/// no more, so a host that is down does not hold a run for hours.
#[derive(Default)]
pub struct Hosts(Mutex<HashMap<String, u32>>);

impl Hosts {
    fn tries(&self, url: &str) -> u32 {
        let failed = self
            .0
            .lock()
            .map_or(0, |failed| failed.get(&host(url)).copied().unwrap_or(0));
        match failed {
            0 => ATTEMPTS,
            _ if failed < FAILURES => 1,
            _ => 0,
        }
    }

    fn note(&self, url: &str, answered: bool) {
        let Ok(mut failed) = self.0.lock() else {
            return;
        };
        match answered {
            true => {
                failed.remove(&host(url));
            }
            false => *failed.entry(host(url)).or_default() += 1,
        }
    }
}

fn host(url: &str) -> String {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_default()
}

/// What the source sent: the file with its version, or word that the version asked about is
/// still the one it serves (304).
#[derive(Debug)]
enum Answer {
    File { body: Vec<u8>, version: Version },
    Unchanged,
}

/// What names a file's version at its source, for the next request to ask whether it changed.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Version {
    etag: Option<String>,
    last_modified: Option<String>,
}

impl Version {
    fn of(response: &reqwest::Response) -> Self {
        let header = |name| {
            let value = response.headers().get(name)?.to_str().ok()?;
            Some(value.to_owned())
        };
        Self {
            etag: header(ETAG),
            last_modified: header(LAST_MODIFIED),
        }
    }

    fn is_known(&self) -> bool {
        self.etag.is_some() || self.last_modified.is_some()
    }

    fn ask_if_changed(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match (&self.etag, &self.last_modified) {
            (Some(etag), _) => request.header(IF_NONE_MATCH, etag),
            (None, Some(date)) => request.header(IF_MODIFIED_SINCE, date),
            (None, None) => request,
        }
    }
}

/// The body at `url`. A 429, a 5xx or a connection broken mid-answer is asked again after the
/// server's `Retry-After`, else after `pause` doubled each time; any other refusal, a
/// connection the host refuses or never answers, and a redirect the client does not follow,
/// fail at once.
pub async fn fetch(http: &reqwest::Client, url: &str, pause: Duration) -> Result<Vec<u8>, String> {
    file(ask(|| http.get(url), pause, MAX_BODY, ATTEMPTS).await?)
}

/// The body at `url`, asked for as [`fetch`] does, and kept in `cache` with its version: the
/// next call asks the source whether it changed, and reads an unchanged file from the cache.
/// The cache is a convenience: one that cannot be read or written means a whole download.
/// `hosts` holds how the run's hosts have answered so far.
pub async fn fetch_kept(
    http: &reqwest::Client,
    url: &str,
    pause: Duration,
    cache: &Path,
    hosts: &Hosts,
) -> Result<Vec<u8>, String> {
    let tries = hosts.tries(url);
    if tries == 0 {
        return Err(format!(
            "not asked: {} failed {FAILURES} times in a row",
            host(url)
        ));
    }
    let kept = Kept::of(cache, url);
    let known = kept.read().await;
    let request = || match &known {
        Some((version, _)) => version.ask_if_changed(http.get(url)),
        None => http.get(url),
    };
    let answer = ask(request, pause, MAX_BODY, tries).await;
    hosts.note(
        url,
        answer
            .as_ref()
            .map_or_else(|failed| failed.answered, |_| true),
    );
    match (answer?, known) {
        (Answer::Unchanged, Some((_, body))) => Ok(body),
        (Answer::File { body, version }, _) => {
            kept.write(&version, &body).await;
            Ok(body)
        }
        (Answer::Unchanged, None) => Err(UNASKED_304.to_owned()),
    }
}

const UNASKED_304: &str = "the source answered 304 Not Modified to a request that asked nothing";

/// The answer to `form` posted to `url`, for a site that hands its table out only through a
/// form's button; asked again as [`fetch`] is.
pub async fn post_form(
    http: &reqwest::Client,
    url: &str,
    form: &[(&str, &str)],
    pause: Duration,
) -> Result<Vec<u8>, String> {
    file(ask(|| http.post(url).form(form), pause, MAX_BODY, ATTEMPTS).await?)
}

fn file(answer: Answer) -> Result<Vec<u8>, String> {
    match answer {
        Answer::File { body, .. } => Ok(body),
        Answer::Unchanged => Err(UNASKED_304.to_owned()),
    }
}

/// One URL's file in the cache, named by the URL's hash, beside its version.
struct Kept {
    body: PathBuf,
    version: PathBuf,
}

impl Kept {
    fn of(cache: &Path, url: &str) -> Self {
        let name = format!("{:x}", Sha256::digest(url.as_bytes()));
        Self {
            body: cache.join(&name),
            version: cache.join(format!("{name}.json")),
        }
    }

    async fn read(&self) -> Option<(Version, Vec<u8>)> {
        let version = tokio::fs::read(&self.version).await.ok()?;
        let version: Version = serde_json::from_slice(&version).ok()?;
        let body = tokio::fs::read(&self.body).await.ok()?;
        version.is_known().then_some((version, body))
    }

    /// Keeps the file when the source names its version, else forgets the old one, so a stale
    /// copy never stands for a file that changed. The version is written last: one on disk
    /// always has its whole body beside it.
    async fn write(&self, version: &Version, body: &[u8]) {
        let _ = tokio::fs::remove_file(&self.version).await;
        if !version.is_known() {
            let _ = tokio::fs::remove_file(&self.body).await;
            return;
        }
        let written = async {
            if let Some(cache) = self.body.parent() {
                tokio::fs::create_dir_all(cache).await?;
            }
            tokio::fs::write(&self.body, body).await?;
            let version = serde_json::to_vec(version).map_err(std::io::Error::other)?;
            tokio::fs::write(&self.version, version).await
        };
        if let Err(error) = written.await {
            tracing::warn!(%error, path = %self.body.display(), "a downloaded file was not kept");
        }
    }
}

/// The answer to the request `build` makes, built again for each try.
async fn ask(
    build: impl Fn() -> reqwest::RequestBuilder,
    pause: Duration,
    limit: usize,
    tries: u32,
) -> Result<Answer, Failure> {
    let mut pause = pause;
    let mut last = String::new();
    for tried in 1..=tries {
        match attempt(build(), limit).await {
            Try::Done(answer) => return answer,
            Try::Again { error, wait: asked } => {
                if tried < tries {
                    tokio::time::sleep(wait(asked, pause)).await;
                }
                pause *= 2;
                last = error;
            }
        }
    }
    Err(Failure {
        error: last,
        answered: false,
    })
}

/// The pause before the next try: what the provider asked, else ours, never over `MAX_WAIT`.
fn wait(asked: Option<Duration>, pause: Duration) -> Duration {
    asked.unwrap_or(pause).min(MAX_WAIT)
}

async fn attempt(request: reqwest::RequestBuilder, limit: usize) -> Try {
    let response = match request.send().await {
        Ok(response) => response,
        // A refused redirect is the client's own rule, so asking again gets the same answer.
        Err(error) if error.is_connect() || error.is_redirect() => {
            return Try::Done(Err(Failure {
                answered: !error.is_connect(),
                error: super::fetch_error(error),
            }));
        }
        Err(error) => return again(super::fetch_error(error), None),
    };
    let status = response.status();
    if status == StatusCode::NOT_MODIFIED {
        return Try::Done(Ok(Answer::Unchanged));
    }
    if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
        let wait = retry_after(&response);
        return again(status.to_string(), wait);
    }
    match response.error_for_status() {
        Err(refused) => refusal(super::fetch_error(refused)),
        Ok(response) => {
            let version = Version::of(&response);
            read_within(response, limit, version).await
        }
    }
}

async fn read_within(mut response: reqwest::Response, limit: usize, version: Version) -> Try {
    let too_large = || refusal(format!("the answer is larger than {limit} bytes"));
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return too_large();
    }
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if body.len() + chunk.len() > limit => return too_large(),
            Ok(Some(chunk)) => body.extend_from_slice(&chunk),
            Ok(None) => return Try::Done(Ok(Answer::File { body, version })),
            Err(error) => return again(super::fetch_error(error), None),
        }
    }
}

fn refusal(error: String) -> Try {
    Try::Done(Err(Failure {
        error,
        answered: true,
    }))
}

fn again(error: String, wait: Option<Duration>) -> Try {
    Try::Again { error, wait }
}

/// The delay a 429 or a 503 asks for, when given in seconds.
fn retry_after(response: &reqwest::Response) -> Option<Duration> {
    let seconds = response.headers().get(RETRY_AFTER)?.to_str().ok()?;
    seconds.trim().parse().ok().map(Duration::from_secs)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use axum::Router;
    use axum::http::StatusCode;
    use axum::routing::get;
    use tokio::net::TcpListener;

    use super::*;

    /// A server answering 429 to the first `busy` requests, then "ok".
    async fn busy_for(busy: u32) -> (String, Arc<AtomicU32>) {
        failing_for(busy, StatusCode::TOO_MANY_REQUESTS).await
    }

    /// A server answering `status` to the first `times` requests, then "ok".
    async fn failing_for(times: u32, status: StatusCode) -> (String, Arc<AtomicU32>) {
        let asked = Arc::new(AtomicU32::new(0));
        let seen = asked.clone();
        let app = Router::new().route(
            "/",
            get(move || {
                let seen = seen.clone();
                async move {
                    match seen.fetch_add(1, Ordering::SeqCst) < times {
                        true => (status, "not now"),
                        false => (StatusCode::OK, "ok"),
                    }
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, asked)
    }

    #[tokio::test]
    async fn a_busy_provider_is_asked_again_until_it_answers() {
        let (url, asked) = busy_for(2).await;

        let body = fetch(&reqwest::Client::new(), &url, Duration::from_millis(1)).await;

        assert_eq!(body.unwrap(), b"ok");
        assert_eq!(asked.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_provider_busy_for_too_long_fails_the_request() {
        let (url, asked) = busy_for(u32::MAX).await;

        let body = fetch(&reqwest::Client::new(), &url, Duration::from_millis(1)).await;

        assert!(body.unwrap_err().contains("429"));
        assert_eq!(asked.load(Ordering::SeqCst), ATTEMPTS);
    }

    /// On a clock that only the pauses move.
    #[tokio::test(start_paused = true)]
    async fn the_last_try_is_not_followed_by_a_pause() {
        let (url, _) = busy_for(u32::MAX).await;
        let started = tokio::time::Instant::now();
        let http = reqwest::Client::new();

        fetch(&http, &url, Duration::from_secs(1))
            .await
            .unwrap_err();

        assert_eq!(started.elapsed().as_secs(), 1 + 2 + 4 + 8 + 16);
    }

    #[tokio::test]
    async fn a_provider_that_fails_for_a_moment_is_asked_again() {
        let (url, asked) = failing_for(1, StatusCode::SERVICE_UNAVAILABLE).await;

        let body = fetch(&reqwest::Client::new(), &url, Duration::from_millis(1)).await;

        assert_eq!(body.unwrap(), b"ok");
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_redirect_the_relay_refuses_fails_at_once() {
        let asked = Arc::new(AtomicU32::new(0));
        let seen = asked.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        // Same server, other host name: the relay only follows a redirect on the host asked.
        let elsewhere = format!("http://localhost:{port}/file");
        let app = Router::new().route(
            "/",
            get(move || {
                seen.fetch_add(1, Ordering::SeqCst);
                let elsewhere = elsewhere.clone();
                async move { axum::response::Redirect::temporary(&elsewhere) }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = super::super::http_client().unwrap();

        let body = fetch(
            &http,
            &format!("http://127.0.0.1:{port}/"),
            Duration::from_millis(1),
        )
        .await;

        assert!(body.unwrap_err().contains("redirect"));
        assert_eq!(
            asked.load(Ordering::SeqCst),
            1,
            "a refused redirect is asked again"
        );
    }

    #[test]
    fn a_provider_cannot_make_a_run_wait_for_hours() {
        let asked = Some(Duration::from_secs(86_400));

        assert_eq!(wait(asked, Duration::from_secs(30)), MAX_WAIT);
        assert_eq!(wait(None, Duration::from_secs(30)), Duration::from_secs(30));
        assert_eq!(
            wait(Some(Duration::from_secs(5)), Duration::from_secs(30)),
            Duration::from_secs(5)
        );
    }

    #[tokio::test]
    async fn an_answer_over_the_size_cap_fails_without_being_held_whole() {
        let app = Router::new().route("/", get(|| async { "x".repeat(4096) }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let http = reqwest::Client::new();
        let error = ask(|| http.get(&url), Duration::from_millis(1), 1024, ATTEMPTS)
            .await
            .unwrap_err();

        assert!(error.error.contains("larger than"), "{error:?}");
    }

    #[tokio::test]
    async fn a_form_is_posted_and_posted_again_when_the_provider_fails_for_a_moment() {
        let asked = Arc::new(AtomicU32::new(0));
        let seen = asked.clone();
        let app = Router::new().route(
            "/",
            axum::routing::post(move |form: axum::Form<Vec<(String, String)>>| {
                let seen = seen.clone();
                async move {
                    match seen.fetch_add(1, Ordering::SeqCst) {
                        0 => (StatusCode::SERVICE_UNAVAILABLE, String::new()),
                        _ => (StatusCode::OK, format!("{:?}", form.0)),
                    }
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let body = post_form(
            &reqwest::Client::new(),
            &url,
            &[("export", "CSV")],
            Duration::from_millis(1),
        )
        .await;

        assert_eq!(body.unwrap(), br#"[("export", "CSV")]"#);
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    /// A server whose file is `version`, answering 304 when asked for the version it has.
    async fn versioned(version: Arc<std::sync::Mutex<&'static str>>) -> (String, Arc<AtomicU32>) {
        let sent = Arc::new(AtomicU32::new(0));
        let counted = sent.clone();
        let app = Router::new().route(
            "/",
            get(move |headers: axum::http::HeaderMap| {
                let (version, counted) = (version.clone(), counted.clone());
                async move {
                    let now = *version.lock().unwrap();
                    let tag = format!("\"{now}\"");
                    let asked = headers.get("if-none-match").and_then(|v| v.to_str().ok());
                    if asked == Some(tag.as_str()) {
                        return (StatusCode::NOT_MODIFIED, [("etag", tag)], String::new());
                    }
                    counted.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, [("etag", tag)], now.to_owned())
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, sent)
    }

    #[tokio::test]
    async fn an_unchanged_file_is_not_downloaded_again_and_a_changed_one_is() {
        let version = Arc::new(std::sync::Mutex::new("v1"));
        let (url, sent) = versioned(version.clone()).await;
        let cache = tempfile::TempDir::new().unwrap();
        let http = reqwest::Client::new();
        let hosts = Hosts::default();
        let get = || fetch_kept(&http, &url, Duration::from_millis(1), cache.path(), &hosts);

        assert_eq!(get().await.unwrap(), b"v1");
        assert_eq!(get().await.unwrap(), b"v1", "the kept copy, on a 304");
        assert_eq!(sent.load(Ordering::SeqCst), 1, "sent whole once");

        *version.lock().unwrap() = "v2";
        assert_eq!(get().await.unwrap(), b"v2");
        assert_eq!(sent.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_host_that_keeps_failing_is_soon_left_alone() {
        let (url, asked) = busy_for(u32::MAX).await;
        let (cache, hosts) = (tempfile::TempDir::new().unwrap(), Hosts::default());
        let http = reqwest::Client::new();
        let mut asks = Vec::new();

        for file in 0..5 {
            let url = format!("{url}?file={file}");
            let pause = Duration::from_millis(1);
            fetch_kept(&http, &url, pause, cache.path(), &hosts)
                .await
                .unwrap_err();
            asks.push(asked.swap(0, Ordering::SeqCst));
        }

        assert_eq!(asks, [ATTEMPTS, 1, 1, 0, 0]);
    }

    #[tokio::test]
    async fn a_host_that_answers_again_gets_every_try_again() {
        let (url, asked) = busy_for(ATTEMPTS).await;
        let (cache, hosts) = (tempfile::TempDir::new().unwrap(), Hosts::default());
        let http = reqwest::Client::new();
        let get = |url: String| {
            let (http, cache, hosts) = (&http, &cache, &hosts);
            async move { fetch_kept(http, &url, Duration::from_millis(1), cache.path(), hosts).await }
        };

        get(url.clone()).await.unwrap_err();
        assert_eq!(hosts.tries(&url), 1);
        get(format!("{url}missing")).await.unwrap_err();
        assert_eq!(hosts.tries(&url), ATTEMPTS, "a 404 is an answer");
        get(url.clone()).await.unwrap();

        assert_eq!(asked.load(Ordering::SeqCst), ATTEMPTS + 1);
    }

    #[tokio::test]
    async fn a_host_that_refuses_the_connection_is_not_asked_again() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        drop(listener);

        let (http, long_pause) = (reqwest::Client::new(), Duration::from_secs(60));
        let asked = fetch(&http, &url, long_pause);
        let body = tokio::time::timeout(Duration::from_secs(10), asked)
            .await
            .expect("a refused connection was asked again after a pause");

        assert!(body.is_err());
    }

    #[tokio::test]
    async fn a_host_that_never_answers_the_connection_is_given_up_quickly() {
        // TEST-NET-1 (RFC 5737): routed nowhere, so the connection is never answered.
        let url = "http://192.0.2.1/";
        let http = super::super::http_client().unwrap();

        let asked = fetch(&http, url, Duration::from_secs(60));
        let body = tokio::time::timeout(super::super::CONNECT_TIMEOUT * 2, asked)
            .await
            .expect(
                "an unanswered connection was waited on past the connect limit, or asked again",
            );

        assert!(body.is_err());
    }

    #[tokio::test]
    async fn a_request_the_provider_refuses_is_not_sent_again() {
        let (url, asked) = failing_for(1, StatusCode::BAD_REQUEST).await;

        let body = fetch(&reqwest::Client::new(), &url, Duration::from_millis(1)).await;

        assert!(body.unwrap_err().contains("400"));
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }
}
