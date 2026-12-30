# botwork-mcp-botq

`mcp-botq` is an MCP server for [botq](https://github.com/botworkz/botq), which runs one-shot jobs
such as builds and tests on a Kubernetes cluster. It lets an agent queue a job and wait for its
result without polling. It serves Streamable HTTP with the MCP endpoint at `/mcp`.

## Tools

| Tool | Description |
|---|---|
| `queue` | Queues a job on a pushed commit: one from the commit's `botq.yaml`, or one defined in the call. Returns the job's number, or the reason it was refused |
| `wait` | Returns the result when the job finishes. If the job failed, the last lines of its log are included |
| `log` | Returns part of a job's log |
| `status` | Returns a job's current state and details |
| `list` | Lists your jobs, and other clients' queued and running jobs |

**Push the commit first.** The server has no access to your files. Run `botq push`, a command of
[botq's client](https://github.com/botworkz/botq/tree/main/botq-client), in the checkout. It prints
the repository's name and the full commit hash, which `queue` takes as `repo` and `commit`.

**`wait` is a long-running tool call.** It returns when the job finishes, however long that takes. A
client that can run tool calls in the background can carry on working in the meantime. If the client
requests progress notifications, one is sent every 20 seconds to keep the call from timing out.

**Interrupting `wait` doesn't cancel the job.** Call `wait` again with the same job number. The server
stores no state, so this also works after it has been restarted. If botq is unavailable, `wait`
retries for 10 minutes before it returns an error.

## Running the server

The server is available as a binary and as a container image, `ghcr.io/botworkz/mcp/mcp-botq`. It
needs no credentials or persistent storage.

| Variable | Description |
|---|---|
| `BOTQ` | Required. The address of botq's API: a loopback address such as `127.0.0.1:7447`, or the path of a Unix socket |
| `BOTQ_MCP_LISTEN` | The address to listen on. Default: `127.0.0.1:8000` |

In Kubernetes, run it in the same pod as the agent and the relay to botq, so that they share the
loopback interface.

With Docker, mount botq's Unix socket, as the container has a loopback interface of its own. The
image runs as user 65532, which needs access to the socket. Publish the port on `127.0.0.1` only:

```bash
docker run \
  -v /run/botq/botq.sock:/run/botq.sock -e BOTQ=/run/botq.sock \
  -e BOTQ_MCP_LISTEN=0.0.0.0:8000 -p 127.0.0.1:8000:8000 \
  ghcr.io/botworkz/mcp/mcp-botq
```

The server exits with status 0 on SIGTERM or SIGINT, also as the first process of a container. This
ends open `wait` calls, but not their jobs.

## Security

**The server has no authentication.** Anyone who can connect to its port can queue jobs and read the
jobs' logs, so don't make the port available to others. To protect against requests from web pages,
it only accepts requests with a `Host` of `localhost`, `127.0.0.1` or `::1`, and rejects any with an
`Origin` header. This doesn't stop other clients, which can send any `Host` they like.

The server doesn't authenticate to botq either. The endpoint in `BOTQ` must already be authenticated,
for example by a proxy that adds a client certificate.
