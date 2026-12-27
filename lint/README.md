# botwork-mcp-lint

`mcp-lint` answers one question: **is this commit clean, so that the lint in CI will pass at its
hash?** It is for an agent, or anyone, who wants to know that before CI says it. The linters it runs
are the means: it wraps none of them, and isn't a way to try them out.

It serves Streamable HTTP with the MCP endpoint at `/mcp`, and has one tool:

| | |
|---|---|
| `lint` | `hash`: a pushed commit, all 40 digits |

The answer's first word is PASSED, FAILED, or INCOMPLETE if something **wasn't looked at**, which is
never a pass. Then it says by which rules, each finding, each linter that didn't look and why, and
what looked, with its version.

**The hash is the whole input.** The rules and the files are those of the commit, whatever its
default branch has. The server decides what it works with: which repositories, which tools, and
whether a repository's rules count.

It knows no linter by name. The server's config lists the tools, with all that is needed to start
them, and the repository's `lint.yaml` picks from that list. **Nothing else is ever started,** and
never a program of a repository's.

## The server's config

```yaml
tools:
- name: shellcheck
  version: "0.11.0"
  url: https://github.com/koalaman/shellcheck/releases/download/v0.11.0/shellcheck-v0.11.0.linux.x86_64.tar.xz
  sha256: 8c3be12b05d5c177a04c29e3c78ce89ac86f1595681cab149b65b97c4e227198
  path: shellcheck-v0.11.0/shellcheck
  args: [--norc, -f, json1]
  variants:
    x: {args: [--norc, -x, -f, json1], scope: set}
  files: ["*.sh", "*.bash"]
  answers: shellcheck-json
- name: yamllint
  version: "1.37.1"
  program: /usr/bin/yamllint
  args: [-f, parsable]
  files: ["*.yaml", "*.yml"]
  answers: pattern
  pattern: '^(?<file>.+?):(?<line>\d+):\d+: (?<message>.*?)( \((?<rule>[^)]+)\))?$'
  config: [.yamllint, .yamllint.yaml, .yamllint.yml]
profiles:
- name: plain
  linters:
  - name: shellcheck
  - name: yamllint
repos:
- name: example
  url: https://github.com/example/example.git
  accept: repo
  profile: plain
```

| `tools` | what rules can name. Nothing else is ever downloaded or started |
|---|---|
| `name`, `version` | what rules ask for, the same to the letter. A tool can be there in several versions: rules that name none get the first |
| `program` | for one that is in the image: its path there. What was clean is kept by this file, by what `reads` names and by Debian's list of installed packages. What it loads beside those, as a Python program does from pip, has to be in `reads`, or a newer one goes unseen |
| `url`, `sha256` | for one that is fetched, on its first use. What has another sha256 isn't used |
| `path` | the program's place in the tar that `url` gives. Without it, `url` gives the program |
| `args` | what it is started with. After these come a `--` and the files. A repository passes none of its own: a `lint.yaml` with `args` is refused |
| `variants` | other ways to start it, which rules can ask for as `shellcheck[x]`: each has `args`, all of them, and a `scope` if that is another |
| `files` | the files that it is for, by globs (below) |
| `scope` | what a clean answer is kept by, so that it isn't started for the same again: `file` (the default), each file's path and content, whatever its commit; or `set`, all the files that it takes together, and if any of them is another it looks at all again |
| `config` | the names of the files that it takes settings from, in whatever directory. **All of the names:** yamllint has three, `.yamllint`, `.yamllint.yaml` and `.yamllint.yml` |
| `reads` | what it has to read beside its checkout, itself and the system's libraries: paths from `/` |
| `answers` | how to read it: `text` (the default: all that it printed is one finding), `pattern`, `shellcheck-json` or `glint-json` |
| `pattern` | for `answers: pattern`: a regex for a line, with the groups `file`, `line`, `rule` and `message`. Only `message` is needed |
| `found` | the exits that mean it found something. The default is `[1]`. 0 is clean, whatever it printed. Any other is a failure, and then it didn't look |
| `batch` | how many files it is given at once. The default is 64. One that compares its files with each other needs them all in one |

A tool is started in the whole checkout, whatever its `scope` is, and the server can't see what it
reads there. **With a wrong entry a file counts as clean that isn't.** So one that follows a file to
others, as shellcheck does with `-x`, is a `set`, and those others have to be among the files that it
takes. One that needs the whole tree is a `set` over `**`.

| `profiles` | the server's own rules |
|---|---|
| `name`, `linters` | `linters` is as in a `lint.yaml` (below) |

| `repos` | the repositories, and no other is looked at |
|---|---|
| `name`, `url` | `url` is an address that git can fetch from. Every ref there is fetched |
| `accept` | `repo`: the commit's `lint.yaml` is the rules. `none`: the profile is |
| `profile` | the rules with `accept: none`, or for a commit that has no `lint.yaml` |

| `store` | where the tools as they were fetched and the answers are kept. Without it, in a directory |
|---|---|
| `url`, `region`, `bucket` | a bucket that speaks S3, asked by its path under `url`. Its login goes in the environment |

## A repository's `lint.yaml`

```yaml
linters:
- name: shellcheck
  version: "0.11.0"
  include: ["jobs/*"]
  exclude: ["vendor/**"]
- name: yamllint
```

| | |
|---|---|
| `name` | the tool's, or `name[variant]` for one of its variants. If the server hasn't got it, it is said that this linter didn't look |
| `version` | the tool's, if it has to be that one. Without it, the server's choice |
| `include` | files that it is given beside the tool's own `files`, by globs |
| `exclude` | files that it isn't given, by globs, whatever takes them |

A profile's linters are the same.

**Globs** go over git's list of the commit's files, by the path alone: no file is read to tell what
it is. One without a `/` is about a file's name, in any directory: `*.sh`. One with a `/` is about
the whole path from the top, where `*` stays in one directory and `**` doesn't: `jobs/*`, `docs/**`.
`{a,b}`, `{,a}`, `?` and `[a-z]` are as usual. A link is given to no linter.

A file with a NUL in it isn't text: a linter that would take it by a glob for some files didn't look
at it, and the answer is INCOMPLETE. A glob for every file, as `**`, passes over it.

In both files nothing is guessed: what YAML could take for a number or a boolean, as `1.0` or `yes`,
is refused where a string is meant, and has to be quoted. An unknown field is refused, and so is one
that is there twice.

## Running it

| | |
|---|---|
| `LINT_CONFIG` | the config's path. The image has an empty one at `/etc/mcp-lint/config.yaml` |
| `LINT_DATA` | a directory for one server alone; the image's is `/data`. Without a bucket the store is its `store`: keep that, or all is fetched and linted anew. The rest is made again at each start |
| `LINT_S3_LOGIN` | the bucket's login, `ID SECRET`, with a space between; or `LINT_S3_LOGIN_FILE`, a file that has it |
| `LINT_MCP_LISTEN` | `127.0.0.1:8000`; the image sets `0.0.0.0:8000` |
| `MCP_ALLOWED_HOSTS` | the names that callers use for it, with a comma between, beside `localhost`, `127.0.0.1` and `::1`. A request with any other `Host` gets a 403 |

It needs `git`, `tar` and coreutils' `timeout`, which the image has, and the tools that aren't
fetched: an image of your own, from this one, is the place for those.

The store has three kinds: `content/`, the tools by their sha256, `answers/`, and `marks/`, which
files of a commit a linter found clean. In a directory the last two are let go after 30 days. In a
bucket that is for lifecycle rules of its own, for `answers/` and `marks/`. A commit starts from the
marks of the nearest of the 16 commits before it that has any.
If the store can't be reached the server goes on without it for that commit, and says so in its log.

An answer is kept, passed or failed, by the commit and all else that it goes by: the rules, the
tools' sums and the server's own program. It then says `on record`. One in which something didn't
look isn't kept.

**No linter may write in the checkout,** a cache neither: what the others saw then isn't the commit
any more, so the answer is INCOMPLETE. Give such a tool the argument that stops it, as `--no-cache`.

A linter has two minutes for one batch, and all of them ten for a commit. The first fetch of a
repository after a start has half an hour, and each later one two minutes. Commits
are linted one after the other.

**Nothing checks who asks,** and an answer can quote a line of any repository in `repos`. So don't
list one that a caller mayn't read.

**What you list in `tools` is what strangers can start,** with your arguments and files of theirs. So:

- never an interpreter or a shell: the files that it is given would be programs;
- look at what a tool loads by itself from the checkout. Some take plugins from there, or settings
  that are code: pylint's `init-hook`, eslint's config in JavaScript. With such a tool on the list
  the server runs what the repository says;
- name nothing in `reads` that a caller mayn't see: a commit can point a tool at it.

**A tool gets to its checkout and to little else.** A commit can name any path from `/`, in a comment
for shellcheck with `-x`, in rustfmt's `#[path]`, in ruff's `extend`, or as a link, and a tool would
follow it and quote what is there. So each is shut in by the kernel's Landlock before it starts, with
all that it starts itself:

| It can | |
|---|---|
| read and write, but not start | the checkout, and a home of its own that is new for each commit, which is its `TMPDIR` too |
| read and start | itself, `/usr`, `/bin`, `/lib`, `/lib64`, `/etc/alternatives` and `/etc/ld.so.cache`, and what its entry names in `reads` |

The server's config, its environment, `LINT_DATA`, the bucket's login and `/proc` aren't among them.
**Where that can't be had no tool is started,** and each answer is INCOMPLETE and says why. It takes
Linux 6.2 with Landlock on, and a container that lets it be asked for, as docker's and containerd's
defaults do. From Linux 6.12 on it can send no signal to the server either, and reach no abstract
socket.

The network isn't shut: the container reaches only the repositories, the tools' addresses and the
store. A tool gets an environment without the server's own variables too, and a time limit.
