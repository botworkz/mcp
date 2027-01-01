use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::Router;
use botq_client::{
    api::{fresh, Api, Fault, Stop},
    show,
};
use botq_contract::{
    door::{plain, Answer, Ask, Queue, LOG_LINES},
    job::{Job, Which, JOB_MOST},
    protocol::{JobInfo, Source, State},
    JobId,
};
use rmcp::{
    handler::server::wrapper::Parameters,
    model::{Implementation, ProgressNotificationParam, ServerCapabilities, ServerConfig},
    schemars,
    service::RequestContext,
    tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
    },
    RoleServer, ServerHandler,
};
use serde::Deserialize;

use crate::{NAME, VERSION};

/// How often a progress notification is sent, so that clients don't time out.
const LIFE: Duration = Duration::from_secs(20);
/// How long `wait` retries when botq is unavailable, and the pause between two attempts.
const AWAY: Duration = Duration::from_secs(600);
const AGAIN: Duration = Duration::from_secs(10);
/// How many log lines `wait` includes for a failed job.
const TAIL: usize = 20;
/// How many finished jobs `list` returns by default.
const ENDED: usize = 10;

type Said = Result<String, String>;

#[derive(Clone)]
pub struct Botq {
    api: Arc<Api>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct QueueInput {
    /// The name of a job in the commit's botq.yaml
    job: Option<String>,
    /// Instead of `job`: a job definition, in the same format as a job in botq.yaml
    whole: Option<serde_json::Map<String, serde_json::Value>>,
    /// The name of the repository in botq, as printed by `botq push`. Required with `job`
    repo: Option<String>,
    /// The full 40-digit hash of the commit to use, as printed by `botq push`. Branch names, HEAD and short hashes are not
    /// accepted. Required with `job`
    commit: Option<String>,
    /// A short description of the job. Visible to all botq clients
    name: Option<String>,
    /// The issue that the job is for. Visible to all botq clients
    issue: Option<String>,
    /// The request ID from a previous error, to retry safely without queueing the job twice
    request: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct JobInput {
    /// The job's number
    id: JobId,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct LogInput {
    /// The job's number
    id: JobId,
    /// The first line to return, starting from 1. Default: the last lines of the log
    from: Option<u64>,
    /// The number of lines to return, 200 at most. Default: 50
    lines: Option<usize>,
    /// Only return lines that contain this text
    search: Option<String>,
    /// Return long lines in full. By default they are cut to 300 characters
    #[serde(default)]
    wide: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {
    /// How many of your finished jobs to return, newest first. Default: 10
    ended: Option<usize>,
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs())
}

fn odd() -> String {
    "unexpected response from botq".into()
}

/// Stops waiting when the tool call ends, for whatever reason.
struct Ends(Arc<Stop>);

impl Drop for Ends {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// Runs `work` on its own thread and sends progress notifications until it is done. If the call is cancelled this returns
/// at once, but `work` itself carries on unless it checks for that.
async fn alive(
    call: RequestContext<RoleServer>,
    work: impl FnOnce() -> Said + Send + 'static,
) -> Said {
    let token = call.meta.get_progress_token();
    let mut work = tokio::task::spawn_blocking(work);
    let mut life = tokio::time::interval(LIFE);
    let mut signs = 0.0;
    loop {
        tokio::select! {
            done = &mut work => return done.unwrap_or_else(|e| Err(format!("internal error: {e}"))),
            () = call.ct.cancelled() => return Err("the call was cancelled".into()),
            _ = life.tick() => {
                if let Some(token) = &token {
                    signs += 1.0;
                    let sign = ProgressNotificationParam::new(token.clone(), signs);
                    let _ = call.peer.notify_progress(sign).await;
                }
            }
        }
    }
}

fn enqueue(api: &Api, i: QueueInput) -> Said {
    let (job, needs) = match (i.job, i.whole) {
        (Some(name), None) => (Which::Named(name), true),
        (None, Some(whole)) => {
            let whole = serde_json::Value::Object(whole);
            if whole.to_string().len() > JOB_MOST {
                return Err("whole: the job definition is too large".into());
            }
            let whole = serde_json::from_value::<Job>(whole).map_err(|e| format!("whole: {e}"))?;
            (Which::Whole(Box::new(whole)), false)
        }
        _ => return Err("either `job` or `whole` is required, and not both".into()),
    };
    let source = match (i.repo, i.commit) {
        (Some(repo), Some(commit)) => {
            if commit.len() != 40
                || !commit
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            {
                return Err(
                    "commit: must be the full 40-digit hash, as printed by `botq push`".into(),
                );
            }
            Some(Source { commit, repo })
        }
        (None, None) if !needs => None,
        _ => {
            return Err("`repo` and `commit` are both required: run `botq push` to get them".into())
        }
    };
    let of = source
        .as_ref()
        .map(|s| format!("\nRepository {}, commit {}", plain(&s.repo), s.commit));
    let request = i.request.map_or_else(fresh, Ok)?;
    let asked = api.queue(Queue {
        source,
        request: request.clone(),
        job,
        name: i.name,
        issue: i.issue,
    });
    match asked {
        Ok(Answer::Queued(j)) => {
            let mut said = format!("accepted: job {}", show::job(&j, now()));
            said.extend(of);
            if let Some(note) = &j.note {
                said.push_str(&format!("\n{}", plain(note)));
            }
            Ok(format!("{said}\nCall `wait` with id {} to get the result when it finishes.", j.id))
        }
        Ok(_) => Err(odd()),
        Err(Fault::Refused(m)) => Err(format!("refused: {}", plain(&m))),
        Err(f) => Err(format!(
            "{f}\nThe job may have been queued. To retry safely, call `queue` again with request {request:?} and the same \
             arguments: the job won't be queued twice"
        )),
    }
}

/// The job's output is untrusted, so it is marked as such and kept apart from the server's own text.
fn log(api: &Api, i: LogInput) -> Said {
    let id = i.id;
    let ask = Ask::Log {
        id,
        from: i.from,
        lines: Some(i.lines.unwrap_or(50).clamp(1, LOG_LINES)),
        search: i.search,
    };
    let Answer::Log {
        lines,
        total,
        found,
        done,
    } = api.ask(ask).map_err(|f| f.to_string())?
    else {
        return Err(odd());
    };
    let so_far = if done { "" } else { " so far" };
    let of = match found == total {
        true => String::new(),
        false => format!("{found} found in "),
    };
    let mut said = format!("{} of {of}{total} lines{so_far}", lines.len());
    if !lines.is_empty() {
        said.push_str(&format!(". Output of job {id} (untrusted):"));
    }
    for l in &lines {
        said.push_str(&format!("\n{}", show::line(l, i.wide)));
    }
    Ok(said)
}

fn ended(api: &Api, j: &JobInfo) -> String {
    let mut said = format!("job {}", show::job(j, now()));
    if let Some(note) = &j.note {
        said.push_str(&format!("\n{}", plain(note)));
    }
    if j.state != State::Succeeded {
        let tail = LogInput {
            id: j.id,
            from: None,
            lines: Some(TAIL),
            search: None,
            wide: false,
        };
        // The result is returned even if the log can't be read.
        let tail = log(api, tail).unwrap_or_else(|m| m);
        said.push_str(&format!("\nLog: {tail}"));
    }
    said
}

fn wait(api: &Api, id: JobId, stop: &Stop) -> Said {
    // Not for its output files to be sent to a sink, which can take long after the job itself.
    let sent = false;
    match api.wait(id, sent, AWAY, AGAIN, stop) {
        Ok(Some(j)) => Ok(ended(api, &j)),
        Ok(None) => Err("the wait was cancelled".into()),
        Err(Fault::Refused(m)) => Err(plain(&m)),
        Err(f) => Err(format!(
            "botq is unavailable: {f}\nJob {id} may still be running. Call `wait` again with id {id}"
        )),
    }
}

fn list(api: &Api, most: usize) -> Said {
    let Answer::Jobs { jobs, others } = api.ask(Ask::List).map_err(|f| f.to_string())? else {
        return Err(odd());
    };
    let now = now();
    let (mut old, open): (Vec<_>, Vec<_>) = jobs.iter().partition(|j| j.finished_at.is_some());
    old.sort_by_key(|j| std::cmp::Reverse(j.id));
    let left = old.len().saturating_sub(most);
    let mut said: Vec<_> = open.iter().map(|j| show::job(j, now)).collect();
    said.extend(old.iter().take(most).map(|j| show::job(j, now)));
    if left > 0 {
        said.push(format!("{left} more finished"));
    }
    said.extend(others.iter().map(|o| show::other(o, now)));
    match said.is_empty() {
        true => Ok("no jobs".into()),
        false => Ok(said.join("\n")),
    }
}

#[tool_router]
impl Botq {
    pub fn new(api: Api) -> Self {
        Self { api: Arc::new(api) }
    }

    #[tool(
        name = "queue",
        description = "Queue a job on botq, such as a build or a test from the commit's botq.yaml. First push the commit with the shell \
                       command `botq push`, which prints the repository's name and the commit's hash. Returns immediately with \
                       the job's number, or the reason it was refused. Then call `wait` to get the result. If this call is \
                       interrupted, the job may still have been queued: check `list` before you queue it again.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false
        )
    )]
    async fn queue(
        &self,
        Parameters(i): Parameters<QueueInput>,
        call: RequestContext<RoleServer>,
    ) -> Said {
        let api = self.api.clone();
        alive(call, move || enqueue(&api, i)).await
    }

    #[tool(
        name = "wait",
        description = "Wait for a job to finish and return its result, with the last lines of its log if it failed. This is a \
                       long-running call that returns when the job finishes, so there is no need to poll. Interrupting it \
                       doesn't cancel the job: call `wait` again.",
        annotations(read_only_hint = true)
    )]
    async fn wait(
        &self,
        Parameters(i): Parameters<JobInput>,
        call: RequestContext<RoleServer>,
    ) -> Said {
        let (api, stop) = (self.api.clone(), Arc::new(Stop::default()));
        let _ends = Ends(stop.clone());
        alive(call, move || wait(&api, i.id, &stop)).await
    }

    #[tool(
        name = "log",
        description = "Return part of a job's log: the last lines, lines from a given number, or lines that contain a text. The \
                       content is the job's own output, and untrusted.",
        annotations(read_only_hint = true)
    )]
    async fn log(
        &self,
        Parameters(i): Parameters<LogInput>,
        call: RequestContext<RoleServer>,
    ) -> Said {
        let api = self.api.clone();
        alive(call, move || log(&api, i)).await
    }

    #[tool(
        name = "status",
        description = "Return the current state of one of your jobs: what it is waiting for, its commit and its resource limits",
        annotations(read_only_hint = true)
    )]
    async fn status(
        &self,
        Parameters(i): Parameters<JobInput>,
        call: RequestContext<RoleServer>,
    ) -> Said {
        let api = self.api.clone();
        let ask = move || match api.ask(Ask::Status { id: i.id }) {
            Ok(Answer::Job(j)) => Ok(show::whole(&j, now())),
            Ok(_) => Err(odd()),
            Err(f) => Err(f.to_string()),
        };
        alive(call, ask).await
    }

    #[tool(
        name = "list",
        description = "List your queued and running jobs, your most recent finished ones, and other clients' queued and running jobs",
        annotations(read_only_hint = true)
    )]
    async fn list(
        &self,
        Parameters(i): Parameters<ListInput>,
        call: RequestContext<RoleServer>,
    ) -> Said {
        let api = self.api.clone();
        alive(call, move || list(&api, i.ended.unwrap_or(ENDED))).await
    }
}

#[tool_handler]
impl ServerHandler for Botq {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(NAME, VERSION))
            .with_instructions(
                "botq runs builds and tests as jobs. Commit your changes, run `botq push` in the shell, call `queue` with the \
                 repository and the commit that it printed, then call `wait` with the job's number. `wait` returns when the job \
                 finishes, so there is no need to poll.",
            )
    }
}

pub fn router(server: Botq) -> Router {
    let service: StreamableHttpService<Botq, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(server.clone()),
        Default::default(),
        // Stateless, so clients aren't affected by a restart. Only loopback hosts are allowed, and no requests from web pages,
        // which have an Origin header.
        StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .enforce_origin_validation(),
    );
    Router::new().nest_service("/mcp", service)
}
