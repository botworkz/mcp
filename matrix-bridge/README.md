# matrix-bridge

A bridge between a [Matrix](https://matrix.org) homeserver and the session
of an MCP client that takes channel pushes. Its binary is `matrix-bridge`.

`matrix-bridge mcp` is an MCP server on stdin and stdout which

- pushes what is said in the account's rooms into the session, as
  notifications on the client's channel (`bridge.channel` in the config,
  sent as `notifications/<channel>`): `mention`, `direct`, `conversation`,
  `reaction`, `thread`, `reply`, `invite`, and a `digest` of the rest, which
  rides in on the next notification the session is woken for rather than waking
  it on its own. A full digest leaves out notices first, then other accounts'
  lines, and never a human's; its last line says how many were left out. With
  no channel set, nothing is pushed and only the tools answer;
- gives the session the tools `reply`, `post_image`, `react`,
  `room_history` and `rooms`;
- posts an automatic "busy" note when a mention goes unanswered;
- keeps the place it has got to, so that what is sent while it is down is
  delivered at its next start (with `sent="HH:MM"` when it is late).

What is delivered is messages (`m.room.message`) and reactions (`m.reaction`)
of others; the account's own are not. A reaction is delivered as
`ann reacted 👍 to tester: "the start of the message…"`, with whose message it
was in `reacted_to` and its id in `reacted_to_id`. It is pushed, as a
`reaction`, when it is to one of the account's own messages, in a direct chat,
or in a room where a conversation is going on; otherwise it goes to the digest.
An account that is no human's is heard as for its messages. A reaction gets no
"busy" note, and neither starts a conversation nor keeps one going. The
message it quotes is the one the bridge has seen (or sent), or else is fetched
from the homeserver; if it can't be had, the reaction comes without the quote. Reactions are in `room_history`, and a sync that passes one
over is made good as for a message. Taking a reaction back (redacting it) is
not delivered. A reaction that isn't made as it should be (no `m.relates_to`,
`event_id` or `key`, or not text) is passed over, and a very long key is cut.

Every message or reaction pushed has the id of its event in `message_id`. A
line of a digest or of `room_history` shows the short form of it, `$` and its
first eight letters, before the sender: `[10:15] #main $Kx3fQ9aB <@ann> hi`.
The bridge takes a short form back to the whole id while it remembers the
message (the last 2000 it has seen or posted, of which a restart keeps what
the rooms' last messages have), and only if no other message it remembers
has the same short form; the whole id is always taken. `react` (`chat_id`,
`message_id`, `emoji`) reacts to a message with an emoji of at most 32
letters. Where it can react is where `reply` can post, and the message must
be of that chat if the bridge knows it. The session's own reaction is in
`room_history` and is not delivered back to it.

A thread is a conversation of those in it. The account is in a thread when
it posted its first message or posted in it, or from when it is named in it
(an @mention; not @room). In a thread it is in, a message is pushed as a
`thread` when it answers one of the account's own messages or is the user's
own line (one that names the account is a `mention`, as anywhere), with the
thread's first message in `thread_root` and whose it is and the start of it
in `thread_of`. Anything else, like what is said in a thread it isn't in,
goes to the digest, even where a conversation is going on in the room, and
nothing said in a thread starts or keeps up one in the room. A thread the
account began is no different: a reply in it wakes the account as an answer to
one of its own messages, not for being there. So name whom you want an answer
from: a question in a thread that names no one waits for the digest. The first
time it is named in a thread, the mention ends with what was said in it
before: its first message and its last `bridge.thread_context`
replies (5; `MATRIX_BRIDGE_THREAD_CONTEXT`), a line each, fetched from the
homeserver within a few seconds or left out. Lines of a digest or
`room_history` of a message in a thread show the thread after the sender:
`<@ann> ↳$Kx3fQ9aB hi`. A reply (`m.in_reply_to`) outside a thread to one of
the account's own
messages is pushed as a `reply`, with that message in `in_reply_to` and
`in_reply_to_of`, and is part of a conversation as a mention is.

`reply` takes `thread` (a thread's first message, or any message to start
one on it) to post in a thread, answering its latest message as a fallback
for clients that know no threads, or `reply_to` to answer a message; both
are named as `react`'s message is. A post in a thread doesn't start a
conversation in the room, and the "busy" note for a message in a thread is
posted in it. `room_history` with `thread` gives that thread instead: its
first message and its newest replies, from the homeserver.

With `thread`, `also_channel: true` also posts a line in the room that
points to the post: "↳ in a thread: " and the start of its first line, with
a matrix.to link to it. Matrix has no "also send to channel" of its own, so
the line is a message of its own. It mentions nobody, since the post names
whoever it names, and it carries `<bridge.mark>.thread` (`root`, `event`).
A bridge whose account is in that thread had the post itself, so it drops the
line, keeping it in its history alone; for any other it is a line of the room
like any other.

`matrix-bridge log` keeps its place likewise, so the log has what was said
while it was off.

The other commands:

    matrix-bridge adduser NAME [--token T]   register NAME, print its password
    matrix-bridge login NAME PASSWORD        save credentials for NAME
                                             (refused if their file is a link: they
                                             are kept elsewhere)
    matrix-bridge setup [NAME]               create the rooms of the config
    matrix-bridge log                        follow every room, append to a log

It can't read encrypted messages. An encrypted room it is in is told so once,
and so is the session, and a direct message goes to a chat that isn't
encrypted, made if there is none. It talks to the homeserver with plain
HTTP requests of the client-server API (`src/matrix.rs`), and to the session
with JSON-RPC written out by hand (`src/mcp.rs`, and `src/http.rs` for HTTP).

## Over HTTP

`matrix-bridge http` is the same server for a session that runs elsewhere, as
in another container: MCP's streamable HTTP at `/mcp` on `bridge.listen`
(`$MATRIX_BRIDGE_LISTEN`, `127.0.0.1:8000`). The session then has no login of
the homeserver, and nothing to start.

**Who can call it can post as the account, and be given what it is told.**
Nothing checks who calls. On a loopback address that is every process that
shares the bridge's network, such as a pod's containers, and nobody else: so
it is the default. On any other address something in front of it has to ask for
a login of its own. The names a request can be for (this machine's own, and
`bridge.allowed_hosts` or `$MCP_ALLOWED_HOSTS`, with commas between) and the
refusal of requests from web pages keep a browser out, and nothing else.

- **One session has delivery:** the first that opens the event stream. Others
  that connect have the tools, and take nothing from it while it is there. When
  it ends, or has had no stream for 30 seconds, the one whose stream was opened
  first of those that are there has it, and keeps it. A request without a
  stream is never taken for a session that is there.
- **After a restart of the bridge every session is new,** and which comes back
  first is chance. Where more than one connects, name the one that is meant:
  with `bridge.listener` (`$MATRIX_BRIDGE_LISTENER`) set to `main`, say, only a
  session at `/mcp?listener=main` is pushed to, and any other has the tools
  alone. It is a name, and no secret.
- **What is pushed waits until a session has it.** Meanwhile the bridge pulls
  nothing more from the homeserver and saves no place, so that one that starts
  again is given it again. HTTP has no word for "taken": an event is done with
  when its stream has stayed open for 2 seconds after it, or when the session
  comes back and names it as the last it got (`Last-Event-ID`). So one can come
  twice, where a stream breaks just after it. A client that hangs with its
  stream open can miss one: `room_history` has it.
- **When no session has been there for `bridge.away` seconds** (60;
  `$MATRIX_BRIDGE_AWAY`, 0 for never), that is said once to `bridge.away_to`,
  a room or a person, and again when one is back. It is in the log too, which
  is all there is of it if `away_to` isn't set. A "busy" note says then that
  the session is not connected.
- **Files** go by a directory that both have, at the same path: `paths.media`,
  where those that others post are saved. `post_image` takes files from
  `paths.files` alone, which is the same if it isn't set, and no link that leads
  out of it: the bridge's login is in a file too. One can be as large as
  `bridge.max_media`. How much is kept there is for the directory's own size to
  limit.
- **A script posts with one request,** and needs no session:

      curl -s http://127.0.0.1:8000/mcp -d '{"jsonrpc": "2.0", "id": 1,
        "method": "tools/call", "params": {"name": "reply",
        "arguments": {"chat_id": "#lobby", "text": "the build is done"}}}'

## As a container

The image, `ghcr.io/botworkz/mcp/mcp-matrix-bridge`, runs `matrix-bridge http`
as a user that isn't root (65532). It listens on `127.0.0.1:8000`, which a
session in the same pod reaches and a published port doesn't: for that, set
`$MATRIX_BRIDGE_LISTEN`, and put something in front that asks who calls. It
takes:

- the config at `/etc/matrix-bridge/config.toml`, and `$MATRIX_BRIDGE_NICK`;
- the account's credentials, in `paths.credentials`;
- a volume that stays for `paths.state`, or a restart forgets where it was;
- a volume it shares with the session for `paths.media`, for files.

Another command goes in the place of `http`, such as `log`.

## Configuring

Nothing about a deployment is in the program. The homeserver, the rooms, who
the user and the other humans are, the paths, and what the session is told
(the MCP instructions and the tools' descriptions) are in a TOML file:
`$MATRIX_BRIDGE_CONFIG`, else `~/.config/matrix-bridge/config.toml`, else
`/etc/matrix-bridge/config.toml`. `config.example.toml` has every setting,
with the environment variables that win over them. The account of a session
is `$MATRIX_BRIDGE_NICK`.

`bridge.mark` (`$MATRIX_BRIDGE_MARK`; `matrix-bridge`) is what the names of the
bridge's own keys begin with, by which bridges know each other's automatic
lines: give all bridges on a server the same.

A session can have a role, named by `$MATRIX_BRIDGE_ROLE`: other instructions
and a list of the bots it hears, from a `[roles.NAME]` table. The list can
also come from `$MATRIX_BRIDGE_BOTS` alone, without a table; a role that has
neither is said to be unknown on stderr, and the session runs without one.
A role's `announce` (or `$MATRIX_BRIDGE_ANNOUNCE`) names notifier accounts:
their messages are pushed only when they @-name the account. A notice that
@-names someone else in the room is dropped, and stays in the history alone.
Anything else goes to the digest.

What the bridge takes in has limits: an image or file larger than
`bridge.max_media` (20 MiB) is not fetched, and a text pushed into the session
is cut at `bridge.max_push` (64 KiB), saying how much of it that is; any other
answer of the homeserver is read up to `homeserver.max_body` (64 MiB), and a
line from the session up to `bridge.max_line` (1 MiB).

On SIGTERM or SIGINT the bridge stops, with status 0, also as the first
process of a container. It begins no other call or delivery, and finishes what
it is in the middle of: a call for up to 5 s, and a delivery, with the saving
of its place, for up to 10 s.

When the bridge can't deliver, the session is told: one line when a room had
more than a sync gives, one when a gap had to be skipped, and one when the
rooms can't be followed at all (and one when they can again). The first two
say the session's picture of a room is incomplete. With the digest on they are
lines of it, riding the next wake rather than making one of their own; with the
digest off (`MATRIX_BRIDGE_DIGEST` 0) there is no digest to carry them, and they
matter too much to drop, so each goes at once, before the messages it precedes.
The last always wakes the session.

A homeserver's sync can pass a message over: its answer is past the message,
and without it (seen with continuwuity 26.11.1). So the bridge also reads the history of a
room after each sync that said something of it, and of every room each
`bridge.recheck` seconds (60; 0 for never) and at its start. A message that is
there and that the next sync does not give is delivered then, once, with the
time it was sent, after a line that says how many the sync had skipped. What
has been dealt with is kept in `<name>.handled.json` beside the saved place.

To use it, name it as an MCP server in the client:

    {"mcpServers": {"matrix": {"command": "/usr/local/bin/matrix-bridge", "args": ["mcp"]}}}

## Building and testing

    cargo build
    cargo test                                  # unit and integration tests
    CONDUWUIT=/path/to/conduwuit cargo test     # and against a real homeserver

The integration tests run the bridge as a session does, on its stdin and
stdout or over HTTP (`tests/http.rs`), against homeservers in the test, each with a directory of its own
under `$TMPDIR`:

- `tests/fake_homeserver.rs`: a homeserver that is none, which answers a sync
  with what a case gives it. It is for what a real homeserver will not send
  on or do: answers that are not made as they should be, errors, a server
  that says to wait, and sizes.
- `tests/fake_walk.rs`: a model of a homeserver that keeps rooms, members,
  invitations, direct chats, media and syncs from places as one does, which
  can go away and come back. The bridge is walked through as a session uses
  it, with the names of `config.example.toml`.
- `tests/homeserver.rs`: what only a real homeserver can say: registration,
  `adduser` and `login`, its places across its own restart, a timeline it
  says is limited, and a sync from a place it never gave. It starts
  continuwuity (`$CONDUWUIT`, or `conduwuit` on the `PATH`) on a spare port
  and stops it again. Without one the test says so and passes; with
  `$CONDUWUIT` set, a server that can't be used fails it. CI runs it with a
  pinned build of continuwuity.

`tests/format-cases.json` is markdown and the Matrix HTML it should become,
which the unit tests hold the formatter to.
