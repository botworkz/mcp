//! The bridge as an MCP server over HTTP (`matrix-bridge http`), for a
//! session that runs apart from it: at `/mcp`, by MCP's streamable HTTP.
//!
//! - A POST is a message of the session, answered in the response. A call
//!   without a session is answered too, so that a script needs one request.
//! - A GET is a session's stream, on which events are pushed. One session has
//!   delivery: the first with a stream, for as long as it has one, and for
//!   `CLAIM` after, so that it can come back. If the config names a
//!   `listener`, only sessions that say that name are pushed to.
//! - A DELETE ends a session.
//!
//! What is pushed waits here, in order, until a session has it. HTTP has no
//! word for "taken", so an event is done with once the stream that it was
//! written to has stayed open for `SETTLE` after, or the session names it as
//! the last it got when it comes back (`Last-Event-ID`). Until then the
//! bridge pulls nothing more from the homeserver and saves no place: one that
//! starts again is given it again. So an event can come twice, where a stream
//! breaks just after it; it isn't lost.

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use percent_encoding::percent_decode_str;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::bridge::Bridge;
use crate::config::{APP, Config};
use crate::error::{Error, log_err};
use crate::{mcp, stop};

/// A stream that is open for so long after an event was written to it has
/// taken it.
const SETTLE: Duration = Duration::from_secs(2);
/// For so long the session that had delivery can come back to it.
const CLAIM: Duration = Duration::from_secs(30);
/// How often a stream with nothing on it is written to, so that one whose
/// other end has gone is found out.
const ALIVE: Duration = Duration::from_secs(15);
/// The most sessions that are remembered: more, and the longest unused that
/// has no stream is forgotten.
const SESSIONS: usize = 64;

/// The protocol's versions that this answers in, the newest first.
const VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
/// The repository's VERSION, as it was when this was built.
const VERSION: &str = include_str!("../../VERSION").trim_ascii();

const SESSION: &str = "mcp-session-id";

struct Session {
    /// The number of its open stream. A new one takes the place of the last.
    stream: Option<u64>,
    /// When its last stream ended.
    left: Instant,
    /// When it was last heard of.
    used: Instant,
}

struct Inner {
    sessions: HashMap<String, Session>,
    /// Counts the streams.
    streams: u64,
    /// The session that has delivery.
    owner: Option<String>,
    /// What waits, by its number.
    queue: VecDeque<(u64, String)>,
    /// The number of the last event pushed.
    last: u64,
    /// Since when no session has a stream, and whether that was said.
    away: (Option<Instant>, bool),
}

/// The sessions of a bridge that serves HTTP, and what waits for them.
pub struct Desk {
    inner: Mutex<Inner>,
    /// Changes with every change of what waits and who has delivery.
    changed: watch::Sender<()>,
    /// Which run of the bridge an event's id is of: its numbers start again
    /// with the bridge.
    run: String,
}

static DESK: OnceLock<Arc<Desk>> = OnceLock::new();

/// The desk of this bridge, if it serves HTTP.
pub fn get() -> Option<&'static Arc<Desk>> {
    DESK.get()
}

/// When a session has all that was pushed: at once, for a bridge on stdio.
pub async fn taken() {
    if let Some(desk) = get() {
        desk.until(|inner| inner.queue.is_empty()).await;
    }
}

/// When there is a session to push to: at once, for a bridge on stdio.
pub async fn listened_to() {
    if let Some(desk) = get() {
        desk.until(|inner| inner.listening()).await;
    }
}

/// When something waits and there is no session to take it: never, for a
/// bridge on stdio.
pub async fn unheard() {
    match get() {
        Some(desk) => {
            desk.until(|inner| !inner.listening() && !inner.queue.is_empty())
                .await
        }
        None => std::future::pending().await,
    }
}

/// Whether it is known that no session is there: never, on stdio.
pub fn away() -> bool {
    get().is_some_and(|desk| !desk.inner().listening())
}

/// Sixteen random bytes, as text.
fn random() -> std::io::Result<String> {
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

impl Inner {
    /// Whether the session that has delivery has a stream.
    fn listening(&self) -> bool {
        let owner = self.owner.as_ref().and_then(|id| self.sessions.get(id));
        owner.is_some_and(|s| s.stream.is_some())
    }

    /// Gives delivery to the session whose stream was opened first, if the
    /// one that has it is gone, or has had no stream for `CLAIM`.
    fn decide(&mut self) {
        let owner = self.owner.as_ref().and_then(|id| self.sessions.get(id));
        if owner.is_some_and(|s| s.stream.is_some() || s.left.elapsed() < CLAIM) {
            return;
        }
        let open = self.sessions.iter().filter(|(_, s)| s.stream.is_some());
        self.owner = open.min_by_key(|(_, s)| s.stream).map(|(id, _)| id.clone());
    }

    /// Forgets the longest unused of too many sessions.
    fn trim(&mut self) {
        while self.sessions.len() > SESSIONS {
            let idle = self.sessions.iter().filter(|(_, s)| s.stream.is_none());
            let Some(id) = idle.min_by_key(|(_, s)| s.used).map(|(id, _)| id.clone()) else {
                return;
            };
            self.sessions.remove(&id);
        }
    }

    /// Everything up to event `n` has been taken.
    fn done(&mut self, n: u64) -> bool {
        let before = self.queue.len();
        while self.queue.front().is_some_and(|(at, _)| *at <= n) {
            self.queue.pop_front();
        }
        self.queue.len() != before
    }
}

/// One open stream. Dropped when it ends, whichever end ended it.
struct Stream {
    desk: Arc<Desk>,
    session: String,
    number: u64,
    /// The last event written to it, and when.
    written: Option<(u64, Instant)>,
    changed: watch::Receiver<()>,
    alive: Instant,
}

impl Stream {
    /// The next piece to write, or none when another has taken its place. It
    /// is asked for only when the piece before it has gone out.
    async fn next(&mut self) -> Option<String> {
        loop {
            self.changed.borrow_and_update();
            let now = Instant::now();
            if let Some((n, _)) = self.written.filter(|(_, at)| now >= *at + SETTLE) {
                self.written = None;
                let done = self.desk.inner().done(n);
                if done {
                    self.desk.changed.send_replace(());
                }
            }
            {
                let inner = self.desk.inner();
                let me = inner.sessions.get(&self.session);
                if me.and_then(|s| s.stream) != Some(self.number) {
                    return None;
                }
                if inner.owner.as_ref() == Some(&self.session) {
                    let after = self.written.map_or(0, |(n, _)| n);
                    if let Some((n, line)) = inner.queue.iter().find(|(n, _)| *n > after) {
                        self.written = Some((*n, now));
                        self.alive = now + ALIVE;
                        let run = &self.desk.run;
                        return Some(format!("id: {run}-{n}\ndata: {line}\n\n"));
                    }
                }
            }
            if now >= self.alive {
                self.alive = now + ALIVE;
                return Some(": \n\n".into());
            }
            let until = match self.written {
                Some((_, at)) => self.alive.min(at + SETTLE),
                None => self.alive,
            };
            tokio::select! {
                _ = self.changed.changed() => {}
                () = tokio::time::sleep_until(until) => {}
            }
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        {
            let mut inner = self.desk.inner();
            if let Some(session) = inner.sessions.get_mut(&self.session)
                && session.stream == Some(self.number)
            {
                session.stream = None;
                session.left = Instant::now();
            }
        }
        self.desk.changed.send_replace(());
    }
}

impl Desk {
    fn new() -> std::io::Result<Desk> {
        Ok(Desk {
            inner: Mutex::new(Inner {
                sessions: HashMap::new(),
                streams: 0,
                owner: None,
                queue: VecDeque::new(),
                last: 0,
                away: (Some(Instant::now()), false),
            }),
            changed: watch::channel(()).0,
            run: random()?,
        })
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    async fn until(&self, done: impl Fn(&Inner) -> bool) {
        let mut changed = self.changed.subscribe();
        loop {
            changed.borrow_and_update();
            if done(&self.inner()) || changed.changed().await.is_err() {
                return;
            }
        }
    }

    /// An event for whichever session has delivery.
    pub fn push(&self, line: String) {
        {
            let mut inner = self.inner();
            inner.last += 1;
            let n = inner.last;
            inner.queue.push_back((n, line));
        }
        self.changed.send_replace(());
    }

    /// A new session.
    fn begin(&self) -> std::io::Result<String> {
        let id = random()?;
        let mut inner = self.inner();
        let now = Instant::now();
        inner.sessions.insert(
            id.clone(),
            Session {
                stream: None,
                left: now,
                used: now,
            },
        );
        inner.trim();
        Ok(id)
    }

    /// Whether there is such a session. It has been heard of now.
    fn known(&self, id: &str) -> bool {
        let mut inner = self.inner();
        let session = inner.sessions.get_mut(id);
        session.map(|s| s.used = Instant::now()).is_some()
    }

    fn end(&self, id: &str) -> bool {
        let known = {
            let mut inner = self.inner();
            let known = inner.sessions.remove(id).is_some();
            inner.decide();
            known
        };
        self.changed.send_replace(());
        known
    }

    /// Opens a stream for a session, which says what it got `last` if it had
    /// one before.
    fn open(self: &Arc<Self>, id: &str, last: Option<&str>) -> Option<Stream> {
        let number = {
            let mut inner = self.inner();
            inner.streams += 1;
            let number = inner.streams;
            let session = inner.sessions.get_mut(id)?;
            session.stream = Some(number);
            session.used = Instant::now();
            inner.decide();
            let got = last.and_then(|l| l.strip_prefix(&self.run)?.strip_prefix('-')?.parse().ok());
            if let Some(n) = got.filter(|_| inner.owner.as_deref() == Some(id)) {
                inner.done(n);
            }
            number
        };
        self.changed.send_replace(());
        Some(Stream {
            desk: self.clone(),
            session: id.to_string(),
            number,
            written: None,
            changed: self.changed.subscribe(),
            alive: Instant::now(),
        })
    }

    /// What there is to say of the session, if it has just been away for
    /// `after`, or is back after that was said.
    fn news(&self, after: Duration) -> Option<bool> {
        let mut inner = self.inner();
        inner.decide();
        if inner.listening() {
            let (_, said) = std::mem::take(&mut inner.away);
            return said.then_some(false);
        }
        let since = *inner.away.0.get_or_insert_with(Instant::now);
        let due = !inner.away.1 && since.elapsed() >= after;
        inner.away.1 |= due;
        due.then_some(true)
    }

    /// Sees to who has delivery as time goes by, and says it when no session
    /// is there.
    async fn watch(self: Arc<Self>, bridge: Arc<Bridge>) {
        let after = bridge.cfg.away;
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let after = if after > 0 { after as u64 } else { u64::MAX };
            let news = self.news(Duration::from_secs(after));
            self.changed.send_replace(());
            if let Some(away) = news {
                bridge.say_away(away).await;
            }
        }
    }
}

/// The bytes of a file that the session names, if it is in the directory
/// that the two share. The session doesn't have the bridge's login, and could
/// have it posted otherwise. Where the path leads is looked at before it is
/// opened, so that nothing elsewhere is, and again of the open file, as it can
/// be another by then.
pub fn shared_file(cfg: &Config, path: &Path) -> Result<Vec<u8>, Error> {
    let named = |e: std::io::Error| Error::Io(format!("{}: {e}", path.display()));
    let dir = &cfg.files;
    let outside = || {
        Error::Other(format!(
            "{} is no file in {}, which the bridge posts from",
            path.display(),
            dir.display()
        ))
    };
    let real_dir = dir.canonicalize().map_err(|_| outside())?;
    if !path.canonicalize().is_ok_and(|p| p.starts_with(&real_dir)) {
        return Err(outside());
    }
    // Not waiting for a pipe's other end.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| outside())?;
    let real = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).map_err(named)?;
    let meta = file.metadata().map_err(named)?;
    if !meta.is_file() || !real.starts_with(&real_dir) {
        return Err(outside());
    }
    let mut data = Vec::new();
    file.take(cfg.max_media + 1)
        .read_to_end(&mut data)
        .map_err(named)?;
    if data.len() as u64 > cfg.max_media {
        return Err(Error::Other(format!(
            "{} is larger than the {} bytes a file may have",
            path.display(),
            cfg.max_media
        )));
    }
    Ok(data)
}

#[derive(Clone)]
struct Served {
    bridge: Arc<Bridge>,
    desk: Arc<Desk>,
    hosts: Arc<Vec<String>>,
}

fn refused(status: StatusCode, why: &str) -> Response {
    let body = json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32600, "message": why}});
    json_response(status, body.to_string())
}

fn json_response(status: StatusCode, body: String) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

/// A host as it is in a list or a header, without its port.
fn bare_host(host: &str) -> &str {
    match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    }
}

/// A web page could have a name of its own lead here, and use the login. So
/// the name a request is for has to be one of the bridge's, and one that
/// comes from a page is refused.
async fn checked(State(served): State<Served>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let host = host.map(|h| bare_host(h).to_ascii_lowercase());
    if !host.is_some_and(|h| served.hosts.contains(&h)) {
        return refused(StatusCode::FORBIDDEN, "not a name of this server");
    }
    if headers.contains_key(header::ORIGIN) {
        return refused(StatusCode::FORBIDDEN, "no web page may call this server");
    }
    next.run(request).await
}

/// The session that a request names: none, or one that isn't known.
fn session_of<'a>(desk: &Desk, headers: &'a HeaderMap) -> Result<Option<&'a str>, Box<Response>> {
    let Some(id) = headers.get(SESSION) else {
        return Ok(None);
    };
    match id.to_str().ok().filter(|id| desk.known(id)) {
        Some(id) => Ok(Some(id)),
        // As the protocol has it: the client starts a new one.
        None => Err(Box::new(refused(StatusCode::NOT_FOUND, "no such session"))),
    }
}

/// Whether the one who asks for `uri` can be pushed to: if the config names a
/// listener, only who says that name.
fn listens(cfg: &Config, uri: &Uri) -> bool {
    let named = |pair: &str| {
        let name = pair.strip_prefix("listener=").map(percent_decode_str);
        name.is_some_and(|name| name.eq(cfg.listener.bytes()))
    };
    cfg.listener.is_empty() || uri.query().is_some_and(|q| q.split('&').any(named))
}

async fn posted(
    State(served): State<Served>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(mut msg) = serde_json::from_slice::<Value>(&body) else {
        return refused(StatusCode::BAD_REQUEST, "that is no JSON");
    };
    if !msg.is_object() {
        return refused(StatusCode::BAD_REQUEST, "that is not one message");
    }
    let begins = msg.get("method").and_then(Value::as_str) == Some("initialize");
    if !begins && let Err(refusal) = session_of(&served.desk, &headers) {
        return *refusal;
    }
    if msg.get("method").is_none() || msg.get("id").is_none_or(Value::is_null) {
        return StatusCode::ACCEPTED.into_response();
    }
    let mut session = None;
    if begins {
        // In a version that is known here: the answer says which.
        let asked = msg
            .pointer("/params/protocolVersion")
            .and_then(Value::as_str);
        let version = asked
            .filter(|v| VERSIONS.contains(v))
            .unwrap_or(VERSIONS[0]);
        let version = version.to_string();
        if !msg.get("params").is_some_and(Value::is_object) {
            msg["params"] = json!({});
        }
        msg["params"]["protocolVersion"] = json!(version);
        match served.desk.begin() {
            Ok(id) => session = HeaderValue::from_str(&id).ok(),
            Err(e) => {
                log_err(format!("no session can be made: {e}"));
                return refused(StatusCode::INTERNAL_SERVER_ERROR, "no session can be made");
            }
        }
    }
    let id = mcp::id_as_written(&body);
    let pushed_to = listens(&served.bridge.cfg, &uri);
    // In a task of its own: it is carried out also if the one who asked goes.
    let answered = tokio::spawn(async move {
        let _answering = stop::answering().await;
        mcp::answer_always(served.bridge, msg).await
    });
    let Ok(Some(mut answer)) = answered.await else {
        return refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the bridge failed on this",
        );
    };
    if begins
        && !pushed_to
        && let Some(can) = answer.pointer_mut("/result/capabilities")
    {
        *can = json!({"tools": {}});
    }
    let mut response = json_response(StatusCode::OK, mcp::answer_line(&answer, id.as_deref()));
    if let Some(session) = session {
        response.headers_mut().insert(SESSION, session);
    }
    response
}

async fn streamed(State(served): State<Served>, uri: Uri, headers: HeaderMap) -> Response {
    if served.bridge.passive || !listens(&served.bridge.cfg, &uri) {
        return refused(StatusCode::METHOD_NOT_ALLOWED, "nothing is pushed here");
    }
    let id = match session_of(&served.desk, &headers) {
        Ok(Some(id)) => id,
        Ok(None) => return refused(StatusCode::BAD_REQUEST, "a stream is a session's"),
        Err(refusal) => return *refusal,
    };
    let last = headers.get("last-event-id").and_then(|l| l.to_str().ok());
    let Some(stream) = served.desk.open(id, last) else {
        return refused(StatusCode::NOT_FOUND, "no such session");
    };
    let pieces = futures_util::stream::unfold(stream, |mut stream| async move {
        let piece = stream.next().await?;
        Some((Ok::<_, Infallible>(Bytes::from(piece)), stream))
    });
    let headers = [
        (header::CONTENT_TYPE, "text/event-stream"),
        (header::CACHE_CONTROL, "no-cache"),
    ];
    (headers, Body::from_stream(pieces)).into_response()
}

async fn ended(State(served): State<Served>, headers: HeaderMap) -> Response {
    match session_of(&served.desk, &headers) {
        Ok(Some(id)) if served.desk.end(id) => StatusCode::NO_CONTENT.into_response(),
        Ok(_) => refused(StatusCode::BAD_REQUEST, "no session is named"),
        Err(refusal) => *refusal,
    }
}

/// Serves the bridge at `cfg.listen` for as long as it runs. An error is why
/// it can't.
pub async fn serve(cfg: Arc<Config>) -> Result<(), Error> {
    let desk = Arc::new(Desk::new()?);
    let _ = DESK.set(desk.clone());
    let listener = tokio::net::TcpListener::bind(&cfg.listen).await;
    let listener =
        listener.map_err(|e| Error::Io(format!("can't listen on {}: {e}", cfg.listen)))?;
    let bridge = mcp::start(&cfg);
    if bridge.passive && !cfg.channel.is_empty() {
        // Nobody would see that nothing is pushed.
        return Err(Error::Other(format!(
            "another bridge runs for {}",
            cfg.nick
        )));
    }
    if !bridge.passive {
        mcp::vital(
            "the watch on the session",
            desk.clone().watch(bridge.clone()),
        );
    }
    let mut hosts: Vec<String> = ["localhost", "127.0.0.1", "[::1]"].map(String::from).into();
    hosts.extend(cfg.hosts.iter().map(|h| bare_host(h).to_ascii_lowercase()));
    let served = Served {
        bridge,
        desk,
        hosts: Arc::new(hosts),
    };
    let app = Router::new()
        .route("/mcp", post(posted).get(streamed).delete(ended))
        .layer(DefaultBodyLimit::max(cfg.max_line))
        .layer(from_fn_with_state(served.clone(), checked))
        .with_state(served);
    log_err(format!(
        "{APP} {}",
        botwork_version::format_full(VERSION, botwork_version::GIT_SHA)
    ));
    log_err(format!("starting on {}/mcp", cfg.listen));
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(stream: Option<u64>, left: Instant) -> Session {
        let used = Instant::now();
        Session { stream, left, used }
    }

    #[tokio::test(start_paused = true)]
    async fn who_has_delivery() {
        let desk = Desk::new().unwrap();
        let start = Instant::now();
        let is = |id: &str, stream| {
            let session = session(stream, start);
            desk.inner().sessions.insert(id.into(), session);
        };
        let has = || {
            let mut inner = desk.inner();
            inner.decide();
            (inner.owner.clone().unwrap_or_default(), inner.listening())
        };
        is("a", Some(1));
        is("b", Some(2));
        assert_eq!(has(), ("a".into(), true));
        // Its stream ends: it can come back for a while.
        is("a", None);
        tokio::time::advance(CLAIM - Duration::from_secs(1)).await;
        // A call it makes doesn't make that longer.
        assert!(desk.known("a"));
        assert_eq!(has(), ("a".into(), false));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(has(), ("b".into(), true));
    }

    #[test]
    fn hosts() {
        for (host, bare) in [
            ("a.example:80", "a.example"),
            ("a", "a"),
            ("[::1]:8", "[::1]"),
        ] {
            assert_eq!(bare_host(host), bare);
        }
        assert_eq!(bare_host("[::1]"), "[::1]");
    }
}
