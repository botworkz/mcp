# botwork-mcp-github

`mcp-github` is GitHub's API as one MCP server. It serves Streamable HTTP with the MCP endpoint
at `/mcp`.

- Env vars: `GITHUB_TOKEN`, or `GITHUB_TOKEN_FILE` with a file that has it,
  `GITHUB_API_BASE`, `GITHUB_REQUEST_TIMEOUT_SECS`,
  `GITHUB_MCP_LISTEN` (`127.0.0.1:8000`; the image sets `0.0.0.0:8000`),
  `GITHUB_SHARED`, `GITHUB_MASKS`, `MCP_ALLOWED_HOSTS` and `MCP_ALLOWED_ORIGINS` (below)

**Whoever reaches its port has all that the login can do**, unless it is shared (below): it asks
nobody who they are. The image listens on every address, so publish the port to this machine
alone (`127.0.0.1:8000:8000`) before giving it a login.

It answers only a request whose `Host` is `localhost`, `127.0.0.1` or `::1`, and any other with
403, so that no web page can reach it by a name of its own. To reach it by a container's name, or
through a proxy that passes another `Host` on, name that in `MCP_ALLOWED_HOSTS`: a list with
commas of `host` (any port) or `host:port`, which adds to those three. Unlike with `mcp-echo`, no
value allows every name. With `MCP_ALLOWED_ORIGINS`, such as `https://app.example.com:443`, a
request that has an `Origin` has to have one of these. Without it, `Origin` isn't looked at.

Without a login it reads what is public. What else a call needs is the login's to have:

| Tools, in `src/tools/` | Scope |
|---|---|
| `repos`: branches, commits, tags, releases, checks, alerts, advisories, searches | none for what is public |
| `issues` | `issues` |
| `pulls` | `pull_requests` |
| `contents`: files and branches | `contents` |
| `actions`: runs, jobs, their logs and reruns | `actions` |

A tool can ask only for the calls that its file names, each a method and a path of GitHub's
API: what a caller says fills in a segment of it, and never makes another address.

With `GITHUB_SHARED=true` several callers can share the server and its login, which it then has
to have. A proxy before it names each in the header `x-caller`, with `a-z`, `0-9` and `-` alone. It
has to replace what a caller sends in that header, and be the only way to the server: then a caller
can't choose its own name. A call without such a name is refused. The log says who read or changed
what: the caller, the tool, the repository and the numbers, but no text and no words of a search.
Nobody can then merge, approve a pull request, or change files and branches.

### Masks

On a shared server `GITHUB_MASKS` can name a YAML file that says what each caller may read. It has
masks, each with a name, and the callers with the name of their mask:

```yaml
masks:
  look:
    repos: ["envoyproxy/*", "botworkz/mcp"]
    tools: [list_issues, issue_read]
callers:
  alice: look
  bob: unmasked
default: look
```

- A mask only takes away. A caller with one sees just its tools, and can only read, from the
  repositories in it. No mask can have a tool that writes, searches, or shows security advisories and
  alerts. `src/masks.rs` lists the ones it can have, and without `tools` it has all of those.
- The client checks every request too, so it holds whichever tool sends it.
- `default` is the mask of every caller who isn't in `callers`. Without it they can do nothing.
- A caller who is to have every tool is `unmasked`. With `default: unmasked` that is everybody but the
  callers who are named, so a misspelt name in the file quietly gives every tool.
- The file is read when the server starts. It doesn't start with a mask, tool or name that it
  doesn't know. The first line of its log says that it has masks.
