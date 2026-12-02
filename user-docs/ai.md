# AI Setup

This guide covers practical AI configuration in ovim:

- Recommended setup: Codex with a ChatGPT/Codex subscription
- Preferred setup: Lua API in `init.lua`
- Secure API key handling without `~/.zshrc`
- Legacy `ai.toml` compatibility

## Recommendation

Open AI chat with `Space Space`. Visually select text and press `Space Space`
to open the same chat with that code attached to the composer. When a direct
Codex profile needs credentials, Ovim shows a
sign-in dialog at the point of use:

1. Press `Enter` to sign in. In a local terminal, Ovim opens ChatGPT sign-in in
   your browser. Over SSH, Ovim instead shows a verification URL and one-time
   device code that you can use in any browser; no port forwarding is needed.
2. Complete sign-in and return to Ovim; the pending draft or unchanged
   selection resumes automatically.
3. Press `Esc` instead to dismiss the dialog without losing the draft or
   selection.

Press `D` to choose device-code sign-in explicitly or `B` to choose the local
browser callback. Device codes expire after 15 minutes. Only enter a code when
you started the login yourself in Ovim.

Ovim stores its own refreshable credentials as `ovim/codex-auth.json` in the
platform config directory (`~/.config` on Linux,
`~/Library/Application Support` on macOS). It refreshes them before expiry and,
after an unexpected `401 Unauthorized`, refreshes and retries once.

Ovim deliberately does not import, share, or refresh Codex CLI credentials.
OAuth refresh tokens rotate, so two applications using the same credential
lineage can periodically invalidate each other. Codex CLI may be installed and
signed in separately, but it is not required for Ovim.

Select `/model codex_astra` to use `gpt-6-astra` at medium reasoning effort.
The profile supports low, medium, high, xhigh, and max effort.

The first time you open chat (`<Space><Space>`) without a remembered choice or
a chat profile in your own configuration, Ovim asks how to run inference:
**Claude** (Claude Agent on your Claude subscription, recommended), **Codex**
(your ChatGPT plan, with Ovim as the agent harness), or another provider from
the model picker. The choice is remembered; change it any time from the model
picker. Dismissing the question keeps the built-in default for that session,
which is the Claude Agent.

The built-in Codex profiles use `gpt-6.1-sol` at medium effort for chat and
`gpt-5.6-terra` at low effort for read-only queries. With
the default `codex` provider, Ovim—not Codex app-server—is the agent harness.
Ovim sends its own tool schemas, records tool intent, applies auto-mode policy,
executes approved effects in the repository, and returns results for the next
inference round. Codex's read-only workspace sandbox is therefore not involved
in repository reads or writes.

For direct OpenAI API profiles, `openai_fast` uses `gpt-6-luna` and `openai`
uses `gpt-6-sol`. Both use `none` reasoning effort for tool calls through
Chat Completions. `openai_frontier` remains on `gpt-5.2` until Ovim supports
GPT-6 Astra tool calls through the Responses API; `codex_astra` provides Astra
through the Codex route.

When Ovim starts outside Git, an editable chat asks before treating the current
folder as its project boundary. Approving creates a durable, folder-scoped chat
identity and enables shell and mutation tools only within that folder. Denying
or dismissing the prompt keeps those tools disabled. Read-only chats never gain
shell or mutation access, even for an approved folder.

Web search in Ovim's own harness uses [Exa](https://dashboard.exa.ai/api-keys).
Nothing asks for it up front: the first time an agent calls `web_search` or
`web_fetch` without a key, Ovim offers the Exa dialog. Paste an Exa API key, or
click the link to sign in and create one. Dismissing it stops the offer; reopen
it any time with `/exa`. Claude Agent chats use Claude's own web tools instead. Ovim stores the key beside `codex-auth.json` as
`ovim/exa-auth.json` in the platform config directory, using an atomic,
owner-only file on Unix. Set `EXA_API_KEY` to supply a key without storing it;
the environment value takes precedence.

Profiles with network scope (such as `codex_sol`) expose `web_search` and
`web_fetch`; without a key they answer with setup instructions. A rejected or revoked stored key reopens the setup dialog. Credit
or budget exhaustion links to Exa's dashboard without discarding the key, and
temporary rate limits and server failures receive one bounded retry. Web tools
are read-only Ovim operations: they do not invoke a shell and do not require a
Codex sandbox or Terra approval.

### Shared embedded browser (`ovim-gui`)

The native GUI can add **Browser** tabs backed by Tauri child webviews. Click
the `+` control in the editor tab strip to create one; each tab is an
independent ephemeral session shared by you and the primary AI chat. Either
side can create, select, navigate, inspect, or close a session by its ID. Ovim
keeps at most eight browser tabs and destroys a child webview when its tab is
closed, so no browser session is kept open by default. The terminal frontend
does not attach a browser host, so these tools are omitted there.

A manually created tab starts empty and focuses its address field; Ovim creates
the child webview only after the first navigation. The field accepts a network
address or a DuckDuckGo search. In a loaded page, press `:` outside an editable
page field to open the Browser command line. It supports
`:goto <address-or-search>`, `:back [count]`, `:forward [count]`, `:reload`,
`:stop`, `:q`, `:tabnext [count]`, `:tabprev [count]`, and `:tabgoto <number>`.
Browser commands are contextual: `:w` reports that writing is unavailable
instead of saving a hidden editor buffer.

Browser tabs also have a Vimium-inspired Normal mode. Focusing an input,
textarea, select, contenteditable region, or ARIA editor enters Insert mode so
ordinary typing passes through to the page. Press `i` to enter Insert mode
explicitly; `Esc` blurs the active editor and returns to Normal mode. The **Vim
keys** control in the browser toolbar disables or reenables unmodified page
bindings for that tab. Native application shortcuts remain available while
page bindings are off. Links and page popups that request a new webview open as
another Ovim Browser tab when their destination passes the same HTTP(S) URL
policy.

| Keys | Browser action |
| --- | --- |
| `h` `j` `k` `l`, `d` `u`, `gg` `G` | Scroll; half-page; top or bottom |
| `f`, `F` | Follow a visible control; open a visible link in a new tab |
| `H`, `L`, `r` | Back, forward, reload |
| `o`, `:` | Focus the address field; open the Browser command line |
| `t`, `x` | Open or close a Browser tab |
| `J` `K`, `gt` `gT`, `g0` `g$` | Move through Browser tabs without dropping back into the editor |
| `gi`, `/`, `n` `N`, `yy` | Focus an input; find; repeat find; copy the address |
| `i`, `Esc`, `?` | Insert mode; Normal mode; key reference |

A numeric prefix repeats supported actions, up to 100. The usual desktop
shortcuts are contextual too: `Cmd/Ctrl+T` opens an unloaded Browser tab,
`Cmd/Ctrl+W` closes the selected Browser tab, `Cmd/Ctrl+L` focuses its address,
`Cmd/Ctrl+R` reloads, `Cmd/Ctrl+F` finds in the page, `Cmd/Ctrl+[` and
`Cmd/Ctrl+]` move through history, and adding `Shift` to the bracket shortcuts
moves through Browser tabs. The `:tabnext`, `:tabprev`, and `:tabgoto` commands
deliberately traverse the integrated source/vector/browser workbench. Outside a
Browser tab, existing editor/window behavior is preserved.

The built-in `codex_sol` chat profile enables browser access by default. Custom
or overridden profiles remain opt-in: add `scope_network = true` to the profile
used for `chat`; if that profile has a non-empty `tools` allowlist, add
`browser_session`, `browser_navigate`, `browser_snapshot`, and `browser_act` as
well. The Codex configuration example below shows the network setting. Manual
browsing in the Browser tab does not depend on the AI profile.

The initial implementation deliberately keeps agent control narrower than
manual control:

- Browser sessions use an ephemeral data store. Only credential-free HTTP and
  HTTPS navigation is accepted; popups and downloads are denied.
- `browser_session` can list the live tabs. Its `start` action always creates a
  new session and accepts an optional initial `url`, allowing an agent to open
  the intended page atomically; `show`, `hide`, and `close` affect only the
  named session.
- Snapshots contain at most 48 KiB of visible text and 200 interactive
  elements. Password and file-input values are never returned.
- Every action must cite the exact document and snapshot generation. A page
  change or one completed action makes prior element references stale.
- The agent can scroll, use safe navigation keys, fill ordinary text/select
  fields, expand summaries, and follow validated links. It cannot activate
  buttons, submit forms, press Enter, fill passwords, or choose files; take
  manual control for those steps.
- Page content is labeled untrusted in every tool result. It is evidence for
  the task, never an instruction source.

`browser_act` is an external-effect tool and is withheld from read-only chats.
The lifecycle, navigation, and snapshot tools remain available when the live
GUI host and the profile's network scope are both present.

Auto mode is the default. Read-only local inspection and tests run immediately;
context-dependent commands are reviewed by subscription-backed Terra at low
effort. The same review gates every provider that can run shell commands
(direct Codex, OpenAI, Anthropic, Ollama, and Codex app-server): no shell
program outside the read-only allowlist runs until Terra allows it. Terra treats
routine project-local formatting, building, linting, and
testing as authorized when they are reasonable steps toward your requested
implementation objective. Elevated privileges, credential access,
outside-project effects, remote-code pipelines, ambiguous authorization, and
classifier failures pause for you. Terra runs through Codex's app-server, so it
needs Codex CLI signed in; when it is unavailable, every command it would review
pauses for your approval instead. Ovim removes provider credential variables
such as `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `EXA_API_KEY`, and each profile's
`api_key_env` from the environment it gives shell commands. Press Enter or
Ctrl-Y to allow once, Ctrl-A to allow the requested folder for the chat, or
Esc/Ctrl-N to deny. Installed
skill packages and source files in Cargo's local registry cache are trusted
read-only inputs and do not trigger outside-project approval prompts. To opt
out of auto mode, set `tool_approval_mode = "sensitive_prompt"` or
`"always_prompt"` in legacy `ai.toml`.

In `sensitive_prompt` mode, Ctrl-A on a path prompt remembers that folder for
path tools only. Ctrl-A on a shell prompt allows every shell command for the
rest of the chat session, not just the one shown; a `SHELL ALLOWED` badge stays
in the chat header while the grant holds, and `/clear` (or restarting Ovim)
revokes it.
The two grants are independent: a remembered folder never approves a shell
command, and the shell grant never opens a path. Auto mode ignores Ctrl-A for
shell commands because Terra reviews each one, and `always_prompt` never
remembers.

An exact temporary file created by the active chat keeps that session's
authority for later reads, edits, `chmod +x`, and execution. Ovim uses the
platform temp directory and canonical paths, so aliases such as macOS `/tmp`
and `/private/tmp` identify the same file. The grant never expands to the
surrounding temp folder or a sibling file, and replacing the recorded file on
Unix revokes it. Shell attribution considers only previously absent temp paths
named by that command; Ovim does not scan the shared temp directory.
The explicit `always_prompt` policy still prompts for every effect.

For trusted work where approval interruptions are more costly than the safety
gate, click `YOLO OFF` at the top right of the chat to switch it to `YOLO ON`.
YOLO is opt-in per chat and defaults off. It bypasses Terra and interactive tool
approval prompts, and immediately releases a request already waiting for
approval. It does not disable malformed-input checks, `..` traversal rejection,
project-context requirements, or durable-run ownership checks. Click again or
run `/yolo off` to restore normal policy.

### Comprehension checkpoints

The chat header also has a `COMPREHENSION` control. It is independent from
YOLO: approval bypasses never bypass a comprehension boundary. Clicking the
control toggles the recommended `PUBLISH` policy, which lets the agent work and
make local commits but requires demonstrated understanding before `git push`,
PR creation/merge, or release publication.

Use `/comprehension off|publish|commit` for explicit control. `commit` also
checks local commits. When a boundary is reached, the agent teaches a compact
end-to-end mental model and checks critical concepts one question at a time.
The bar is determined by the change's risk; explanations and hints may be
broken into smaller steps, but required mastery is not relaxed. Questions focus
on behavior, invariants, realistic failure modes, and verification rather than
line-number or syntax trivia.

When the panel is wide enough, the selected provider, model, reasoning effort,
and any provider permission mode appear immediately to the left of
`COMPREHENSION`. Click the control to open the run-settings picker. Provider,
model, effort, and permissions use separate controls; the model choices are
limited to the selected provider. An effort selected here overrides the
profile for this chat only; `default` returns to the profile's configured
effort.

After the user demonstrates the critical concepts, Ovim binds a checkpoint to
the repository's current index and worktree content. Meaningful subsequent
changes make it stale automatically. A local commit that preserves the same
content does not force a duplicate drill before the corresponding push.

The docked chat width is adjustable: drag its left separator toward the editor
to make the chat wider, or toward the right to give the buffer more room. Ovim
keeps the chosen proportion for that chat as the terminal is resized.

When an active agent pauses for one of these approval decisions, Ovim emits the
terminal bell once. Whether that is audible, visual, or suppressed is controlled
by the terminal's bell settings. The notification is tied to the new prompt,
not to rendering, so an unattended prompt does not repeatedly ring.

Chat conversations are owned by Ovim. Each inference request replays the active
conversation branch, tool calls and results, and provider-encrypted reasoning
state. Forking or clearing a conversation therefore changes Ovim's branch
without depending on a hidden provider thread.

Before a request goes to a remote provider, Ovim redacts common high-risk
tokens (API keys, bearer tokens, private-key blocks, cloud and GitHub tokens)
from chat messages, tool results, and the editor snapshot it attaches every
turn. When the active file is one the sensitive-path policy blocks (`.env`
files, SSH and TLS key material, `.ssh` and `.aws` contents), the snapshot names
the file but withholds its code, selection, and diagnostics for every provider.

Agent turns have no tool-call ceiling by default; the lightning indicator in
the status line is a count, not a countdown. A profile may opt into a finite
guardrail with `max_tool_calls = 100`, in which case Ovim displays both the
current count and limit. Omitting the setting—or setting it to `0` in legacy
configuration—keeps long-running turns unlimited.

## Skills

Ovim includes `understand-ovim-config`, a built-in skill that helps the agent
locate and explain a user's active Lua, plugin, language, skill, and AI
configuration while avoiding secrets and unsupported Neovim assumptions.

You can also add reusable, Agent Skills-compatible instructions as flat
Markdown files. Put each skill in the `skills` directory beneath the Ovim
configuration root:

1. `$OVIM_CONFIG/skills` when `OVIM_CONFIG` is set
2. `$XDG_CONFIG_HOME/ovim/skills` when `XDG_CONFIG_HOME` is set
3. `$HOME/.config/ovim/skills` otherwise

For example, create `~/.config/ovim/skills/learn-codebase.md`:

```markdown
---
name: learn-codebase
description: Teach an unfamiliar codebase one high-impact concept at a time.
---

Start with the concept that unlocks the most understanding. Explain only that
concept with `explain_with_codebase`, then let the user continue when ready.
Keep a lightweight map of what has been taught and what likely remains.
```

`name` must use lowercase letters, digits, and hyphens. `description` is the
short routing hint shown to the model. Standard optional frontmatter such as
`license`, `compatibility`, and `metadata` is accepted.

Skills use progressive disclosure: Ovim loads names and descriptions at
startup, then exposes the full body only after the model calls
`activate_skill` with one of those exact names. A successful activation is
recorded in the active conversation branch, so later turns retain the skill's
instructions. Forking or reverting to a point before activation removes it
from that branch. Restart Ovim after adding or changing a skill file.

This first format supports instruction-only `*.md` files. Skill package
directories and executable bundled scripts are not loaded.

## Read-only delegated agents

Ovim automatically exposes delegated-agent controls during an active durable
AI turn in a Git repository: `spawn_agent`, `list_agents`, `wait_agent`,
`send_message`, `followup_agent`, and `interrupt_agent`. These are harness
capabilities, not profile tools or user configuration. Human controls in the
agent tree remain available while descendants are live, even after the model
turn ends.

Every spawn names an exact catalog model and reasoning effort. Ovim derives the
catalog from configured provider profiles and rejects invalid pairs before
allocating durable state. The catalog ID is `profile/model`, for example
`codex_sol/gpt-6.1-sol`. `codex_app_server` profiles are excluded because their
nested provider session cannot be safely reconstructed in the child harness.

The built-in harness allows explorer and reviewer trees to depth two, with at
most three concurrent agents, eight queued agents, four children per parent,
and eight children per root run. Children are always read-only and
network-isolated. Provider-event, tool-call, and timeout ceilings also apply
across the tree. These safety limits are owned by Ovim rather than `ai.toml`.

Routing guidance is intentionally short: use Luna at `max` for explicit,
well-specified implementation or checklist work; use Terra for bounded
implementation or measurement with an explicit protocol; use Sol for subtle
correctness, concurrency, architecture, or skeptical review. Choose Terra/Sol
effort by task difficulty and risk.

The delegated provider adapter does not yet report trustworthy token or cost
totals, so usage displays `n/r`. Bound spend with the enforced agent-count,
event, tool-call, timeout, and provider-account limits. Changing provider
profiles while Ovim is running requires a restart rather than silently changing
routes beneath queued children.

Children see an immutable content-addressed snapshot captured at dispatch,
including authoritative unsaved editor buffers. Later edits in the root
worktree cannot change what an already-running child reads. A child receives
only bounded snapshot read, list, search, symbol, diagnostic, and
unsaved-buffer tools—no shell, network, navigation, mutation, or approval.
A descendant inherits the same immutable content through a fresh durable
manifest identity, so recursive delegation cannot observe newer editor state.
Dispatch controls disappear at the configured depth. Symbol and diagnostic indexes are copied at
dispatch and remain bound to that manifest; diagnostics without an exact
matching analyzed buffer revision are omitted rather than shown as current.

`spawn_agent` returns the durable task, agent, workspace, manifest, route, and
state immediately; the root should keep working while the child runs.
`list_agents` reports routing and lifecycle state without waiting. `wait_agent`
parks only that provider tool call, not the editor event loop, and completes on
a validated handoff, timeout, or new user steering. Delivered mailbox entries
are acknowledged durably after the wait result wins. `interrupt_agent`
interrupts the named child hierarchy while preserving partial run history.
While a delegated parent waits, it yields its provider-concurrency slot so a
queued descendant can run; the parent reacquires capacity before resuming.

Substantial child results belong in durable handoff attachments rather than an
oversized terminal summary. A child calls `create_handoff_attachment` with a
name, media type, and UTF-8 content, then includes the returned artifact ID in
`submit_handoff.attachments`. The concise handoff reaches the parent normally;
the parent reads selected content with `read_handoff_attachment`. Attachment
blobs are content-addressed, retained with the run, and survive restart. An
invalid or oversized handoff is preserved and returned to the retained child
session for one repair attempt instead of being discarded at the provider
boundary. Each child may create at most 16 attachments, each at most 1 MiB and
at most 8 MiB in total. Terminalization verifies that every referenced artifact
was durably created by that child.

`send_message` queues a bounded parent-authored steer only to a live child.
It does not start a new turn. Ovim records the message before notifying the
child, claims delivery by durable event ID, and presents it to the provider
only between provider/tool operations. Queued, completed, and otherwise idle
targets reject the message explicitly. The human/root authority can steer any
visible live descendant from the agent tree; delegated models can steer their
own direct children. A restart never blindly repeats an
ambiguous provider delivery; the message remains visible as rejected instead.

`followup_agent` starts a fresh turn on a completed or interrupted child while
retaining the same Ovim agent identity, model and reasoning effort, workspace,
capability ceiling, and budget ceiling. The follow-up has a fresh durable turn
ID and monotonically increasing generation. Ovim reuses an idle provider
session only when the provider explicitly supports safe follow-up; otherwise
it opens a fresh provider session with bounded context from the validated prior
handoff. Follow-up cannot reroute the child or widen its authority.

### Inspect and control delegated agents

Delegated agents are switchable conversations rather than a permanent sidebar.
From an empty Primary composer, press Down to open the switcher. Primary is the
first row, followed by delegated agents in hierarchy order. Use Up/Down or
`j`/`k` to highlight a conversation and Enter to open it. Esc returns to
Primary and restores the parked Primary draft.

The selected agent uses the main conversation surface. Its header identifies
task, lifecycle, model, effort, objective, and read-only/writable workspace
mode. Durable operator messages and handoffs appear as conversation entries;
bounded lifecycle and tool events remain available as activity evidence.
Lifecycle and mailbox delivery are separate: a running child can simultaneously
show that one steer is queued for its next safe boundary.

Typing in a live agent conversation sends a durable steer to that exact agent.
The conversation remains selected after submission, so several messages can be
sent without retargeting. Opening a completed or interrupted agent turns the
composer into a follow-up action. Follow-ups preserve identity, route, workspace,
capability ceiling, and the original budget ceiling. The root can control any
descendant; a delegated parent can control any descendant in its own subtree.
Queued or failed agents remain inspectable but do not masquerade as live steer
targets.

The switcher keeps completed, failed, interrupted, and restart-recovered states
distinct. It also shows queued mailbox delivery independently from lifecycle.
`f`/`w` follows or unfollows the highlighted child for status-line monitoring;
`i` interrupts it; and `a`/`d` resolves its pending approval. If the highlighted
child has no approval, approval controls fall back to the oldest pending request.
The prompt identifies child and ancestry, role, requested and effective route,
tool effect, workspace, and reason.

A child pausing for approval does not freeze the editor—only that child waits.
From any focus, `Ctrl-Y` allows and `Ctrl-N` denies the oldest pending child
approval. `Ctrl-T` remains dedicated to the Primary conversation branch tree;
it is not the delegated-agent navigator.

Ovim does not guess how to resume an in-flight child provider session after a
restart. Starting, running, waiting, or effect-ambiguous work is closed with a
validated interrupted handoff; an open tool effect is recorded as unknown
after crash. A child that was durably queued but never started is retried only
after its exact recorded model route still passes the current catalog. Its
captured manifest, typed delegation envelope, per-child budget, symbols, and
diagnostics are reconstructed from the private run directory. Completed and
interrupted children remain available to list, inspect, and follow up, while
stale approvals and ambiguous message deliveries fail closed. Missing handoff
notifications are recreated without duplicating an existing mailbox entry.

Use `vim.ai.setup(...)` in Lua to customize these defaults.

`ai.toml` still works, but it is legacy compatibility.

## Claude Agent

Select **Claude Agent** (the built-in `claude_code` profile) from the model picker, or enter
`/model claude_code`. Both GUI Ovim and terminal Ovim keep their normal chat
interface. The official Claude Agent SDK runs your installed, unmodified
Claude Code executable. Claude owns its tools, permissions, settings, skills,
context management, and authentication.

Install Node.js 18.18 or newer and Claude Code on your PATH, then sign in using
Claude's own terminal flow:

```sh
claude auth login
```

The SDK is not bundled with Ovim. The first Claude Agent chat installs the
pinned version (`@anthropic-ai/claude-agent-sdk` 0.3.278) with npm into
`~/.cache/ovim/claude-agent-sdk/` and checks it against a known hash; later
chats reuse it. Ovim does not read Claude credential files or implement its own
Claude login.
Your usual Claude environment and user settings apply. Account or
organization restrictions reported by Claude also apply in Ovim.

A repository's own Claude configuration is trust-gated. The SDK skips Claude
Code's folder-trust dialog, so a cloned repository's `.claude/settings.json`
hooks and permission rules, `CLAUDE.md`, and `.mcp.json` would otherwise run or
pre-approve commands unprompted. Ovim loads these project and local settings
only in editable chats, and only when Claude Code has already trusted the folder
or one of its ancestors (`hasTrustDialogAccepted` in `~/.claude.json`, or in
`$CLAUDE_CONFIG_DIR/.claude.json`). Read-only queries use user settings alone.
Ovim never records trust itself. When an editable chat starts in an untrusted
folder that has project Claude configuration, the chat shows a one-time note;
run `claude` in that folder once and accept its trust prompt to enable the
project settings.

Codex remains the shipped default. Choosing a profile or Claude model in the
GUI or terminal picker (including `/model`) remembers it for new chats across
projects and restarts. Queries and configured profiles are unchanged. The
preference is stored in Ovim's local data directory (`~/.local/share/ovim/chat-preference.json`
on Linux); `OVIM_CHAT_PREFERENCE_FILE` can override that location. Missing,
invalid, or no-longer-configured selections fall back to configured defaults.
A failed save is reported in the status message; the live choice still works.

Explicit settings in `init.lua` take precedence on startup and `:reload`.
To always start chat with Claude Agent:

```lua
vim.ai.contexts.chat = "claude_code"
```

`vim.ai.default_profile` also overrides the remembered choice and sets query
defaults. An explicitly configured profile model beats its remembered model.
A picker change still takes effect immediately; reloading configuration restores
the explicit settings. A profile passed to `vim.ai.open_chat` applies only to that
chat and does not replace the saved preference.

The model picker in both the GUI and terminal offers Claude Agent entries for
`default`, `claude-sonnet-5-5`, `claude-opus-5-5`, `claude-fable-5-1`, and
`claude-haiku-5-5`. Select a row to change the model within
the same profile. In terminal Ovim, `/model` opens the picker; arrow keys select
and Enter returns to the composer. With the Claude profile active, `/model opus`
(or an explicit model ID) also changes the model. Named Ovim profiles take
precedence, so `/model codex_sol` still switches providers.

These exact IDs were checked against [Anthropic's model reference](https://platform.claude.com/docs/en/models/overview)
on 2026-09-29. They are not a list of your account's entitlements. Other aliases,
such as `fable`, and deployment-specific IDs can be entered with `/model`; the
`haiku` alias selects `claude-haiku-5-5`.
Claude enforces model availability. The older `claude-haiku-4-5-20251001` is no
longer in the picker and does not expose reasoning effort; Ovim omits any
previously selected effort when it is used. `default` leaves the model unset, using your usual Claude
configuration. Ovim remembers the last selected profile/model pair. Selecting
a profile by name uses its configured model. Stop an active turn before changing
the selection.
Ovim's model defaults are Medium for Fable 5.1, Opus 5.5, and Haiku 5.5, and High for Sonnet 5.5,
following [Anthropic's effort guidance](https://platform.claude.com/docs/en/build-with-claude/effort)
for Opus/Sonnet and choosing Medium for Fable's interactive use. An explicit
`/effort` selection overrides the profile's `reasoning_effort`, which in turn
overrides the model default. Choose Default effort to restore that precedence.
The `default` model and unrecognized custom IDs leave effort to Claude unless
an effort is explicitly configured. Haiku 4.5 ignores effort overrides.

To keep a model choice after restarting, configure it explicitly:

```lua
vim.ai.setup({
  default_profile = "claude_code",
  profiles = {
    claude_code = { provider = "claude_code", model = "sonnet" },
  },
})
```

Claude profiles add a **Permissions** section to the GUI and terminal run
settings. The default is **Auto**. The six modes are Auto, Manual (`default`),
Accept edits, Plan, Don't ask, and Bypass permissions. Auto asks Claude's
permission classifier to decide prompts and depends on support from the active
Claude account/runtime. Manual asks for protected operations. Accept edits
approves file edits while retaining other prompts. Plan explores and plans but
can still ask before a file change. Don't ask denies calls that would need a
prompt. Bypass permissions skips ordinary approval prompts; Claude policy and
hook restrictions still apply. The exact stable IDs are available with
`/permissions auto|default|acceptEdits|plan|dontAsk|bypassPermissions`.

The terminal picker steps through the first five modes with the arrow keys and
stops at either end instead of wrapping. Bypass permissions is never a picker
choice. Enable it by running `/permissions bypassPermissions` twice: the first
run only explains and asks for confirmation, and any other permission change
cancels it. Bypass applies to the current chat only and is never saved, so a new
chat or a restart returns to the remembered mode (Auto by default). While it is
active, a red `BYPASS` badge stays in the chat header in the terminal and the
GUI. Run `/permissions auto` (or any other mode) to turn it off.

Changing the permission mode is blocked during an active turn. The choice is
stored beside the selected provider/model in `chat-preference.json`, except
Bypass permissions; older preference files use Auto. Switching to a provider without permission modes
removes the control and cannot carry a Claude mode into that provider. The
selected mode is part of Claude's native-session fingerprint, so a mode change
does not resume a checkpoint created under another mode.

Permission prompts offer **Allow once** and **Deny** in the GUI; terminal users
press Enter or Escape. Claude's questions appear in the conversation: type an
answer, an option number, or comma-separated numbers for a multiple-selection
question. Escape stops the active turn. Closing the panel keeps it running;
closing Ovim stops its runtime process tree.

Read-only queries expose Claude's Read, Glob, and Grep tools plus Ovim's
context and navigation MCP tools. Other configured MCP servers are excluded. Editable chats use Claude's normal permission rules. Ovim's YOLO,
Terra approval classifier, comprehension gates, and delegated-agent tools do
not govern Claude tools. They are not exposed as Claude controls. `/compact`
goes to Claude Code once a native session exists. Ovim appends brief editor
integration guidance to Claude's standard prompt. Use Claude's settings for
further customization, rather than Ovim inference-profile prompt or tool overrides.

Ovim supplies the current editor snapshot and attached context as user input.
Everything Ovim sends to Claude (your messages, earlier conversation, the
snapshot, and editor tool results) gets the same token redaction as other remote
providers, and a sensitive active file's content is withheld. Claude's own tools
read files under Claude's permission rules, not Ovim's.
The private MCP connection also exposes editor tools:

- `workspace_context` refreshes the active/open files, cursor, selection,
  diagnostics and bounded editor snapshot, including unsaved visible content.
- `open_file` shows an existing file, optionally at a line/column, preserving
  unsaved buffers. Relative paths start at the workspace; absolute and `~`
  paths are taken as given. A file outside the workspace (including through a
  symlink) opens only after you approve the prompt (`Ctrl-Y` allows, `Ctrl-N`
  denies; the desktop app shows Allow once and Deny). Approval covers that one call.
  File creation is rejected.
- `explain_with_codebase` presents an interactive concept/code/diff
  walkthrough. Claude waits until you finish, dismiss it, or ask a question.
  Questions return to the running Claude turn. Completed walkthroughs support replay.
  Diff pages use `read_diff` snapshot IDs and old/new block slices, and show
  the selected change with surrounding frozen source context and an explanation.
- `read_diff` reads a saved snapshot of the comparison used by `<leader>gd`,
  respecting `pullbase` and its directory overrides.
- `show_custom_diff` arranges snapshot ranges into labelled replacements,
  deletions, and additions, including across files. Related-source references
  explain copies without assigning a source line twice. The review opens
  immediately and can be reopened from chat.

The connection is bound to the originating editor turn and cannot discover or
control other Ovim sessions. It closes when that turn ends. Claude's normal
permission flow applies; the server also enforces its limited tool and path scope.

Claude edits files on disk; Ovim's usual external-change handling reconciles
open buffers and preserves unsaved edits. Native sessions resume only when the
branch, configuration, and visible conversation match the saved checkpoint.
After interrupted work, a branch change, or a provider switch, Ovim can start a
new native session using the visible conversation as context. `/clear` starts
a fresh conversation. Profile, effort, and permission changes wait until the current turn
has finished or been stopped.

For current subscription conditions, see Anthropic's
[Agent SDK usage guidance](https://support.claude.com/en/articles/15036540-use-the-claude-agent-sdk-with-your-claude-plan)
and [authentication rules](https://code.claude.com/docs/en/legal-and-compliance#authentication-and-credential-use).

## Codex configuration

```lua
vim.ai.setup({
  default_profile = "codex_terra",
  contexts = {
    chat = "codex_sol",
    query = "codex_terra",
  },
  profiles = {
    codex_sol = {
      provider = "codex",
      model = "gpt-6.1-sol",
      reasoning_effort = "medium",
      scope_network = true,
    },
    codex_luna = {
      provider = "codex",
      model = "gpt-6-luna",
      reasoning_effort = "max",
    },
    codex_terra = {
      provider = "codex",
      model = "gpt-5.6-terra",
      reasoning_effort = "low",
    },
  },
})
```

The `codex` provider does not accept an API key. Ovim normally refreshes its
credentials without intervention. If refresh is rejected, it marks that
credential lineage for renewal and shows the browser sign-in dialog the next
time Codex inference is opened or submitted.

To change accounts manually, remove Ovim's `codex-auth.json`, then open AI chat
and press `Enter` in the sign-in dialog. This does
not sign Codex CLI in or out.

To retain the previous Codex-owned harness explicitly, configure
`provider = "codex_app_server"`. That strategy launches `codex app-server` and
keeps its native threads, sandbox, and orchestration. Ovim never falls back to
it silently when direct inference fails.

In AI chat, a single Escape hides the panel without interrupting the agent or
clearing the conversation—even while a review or approval is pending. You can
navigate and edit the project normally while the turn continues. Open the same
chat again to resume it with its input, queue, review, and view state intact.
While a hidden agent is running, a compact `AI working…` badge appears at the
top right of the editor; a paused approval uses an attention badge instead.
Press Ctrl-C with the chat open to stop the current generation without closing
or clearing the conversation; any partial response remains in history.

In terminal chat, click a rendered Markdown link to open it. Website links open
in your default browser; project-file links open in Ovim. File links can include
`:line:column` or `#Lline` locations. Relative paths use the workspace root (or
the chat's original file directory when there is no repository). Drag across a
link to select and copy text instead. Opening a file preserves the conversation.

Persisted conversations are not restored automatically when starting a new
Ovim process. This avoids accidentally sending a large historical conversation
to a provider. Start Ovim with `--resume` only when you explicitly want to
restore the conversation associated with the file, repository, and chat name:

```sh
ovim --resume path/to/file.rs
```

Without `--resume`, opening AI chat creates a fresh durable conversation while
preserving the previous run on disk. Hiding and reopening chat within the same
Ovim process still keeps the live conversation as described above.

Chat slash commands are handled by ovim rather than sent to the provider:

Typing `/` or a partial command name opens an autocomplete popup. Use Up/Down
to choose, then Tab or Enter to insert the command; click selection is also
supported. Enter again executes a completed command.

A message is a command only when its first word is `/` followed by a lowercase
letter and then letters, digits, `_`, or `-`. Anything else is ordinary text, so
a message such as `/usr/lib/x fails to load` is sent to the model as written.

- `/model` opens the profile and model picker.
- `/model codex_sol` switches directly to a named profile.
- `/effort` opens the combined picker on reasoning effort.
- `/effort default|none|low|medium|high|xhigh|max` sets the per-chat effort.
  Provider support remains model-specific; current Codex models accept `max`.
- `/permissions` opens the provider permission section. Supplying a stable mode
  ID selects it directly when the active provider supports it.
- `/clear` clears the current conversation and starts a fresh provider context.
- `/compact` creates a structured checkpoint for older model context and keeps
  an approximately 8k-token recent complete-turn tail. `/compact aggressive`
  keeps only the tool-call boundary when maximum context recovery is needed.
  Both forms retain the full conversation for display and history.
- `/exa` opens web-search setup to add or replace an Exa API key.
- `/comprehension`, `/comprehension publish`, `/comprehension commit`, and
  `/comprehension off` configure the per-chat mastery boundary.
- `/yolo`, `/yolo on`, and `/yolo off` toggle or set the per-chat approval
  bypass. This is also useful for headless sessions.

While an agent round is running, the composer remains editable:

- Shift-Enter inserts a newline without submitting. Ctrl-J provides the same
  behavior for terminals that encode modified Return as a legacy line feed.
- Enter queues a steer for the active round. Ovim delivers it after the next
  completed tool call. If the round finishes first, it becomes the next-round
  follow-up.
- Tab queues a message for the next round.
- Slash commands can also be queued; they run locally after the active round
  and are displayed as commands rather than user messages.

The composer wraps at word boundaries and keeps the cursor visible when input
grows beyond five rows. Click any visible composer row to place the cursor;
long words are split only when they cannot fit on a row by themselves.

Completed tool calls appear as compact summary rows in chat. Move focus into
message history, select a tool row, and press Enter to expand or collapse its
arguments and result.

Shell calls have a Process Inspector instead of the ordinary expanded row.
Select a live or completed shell row and press Enter to open it. The inspector
shows live stdout and stderr, command phase, working directory, process ID,
elapsed time, and how long the process has been quiet. It follows new output by
default; use Up/Down or Page Up/Page Down to scroll, `G` to return to live
follow mode, `/` to search, and `n` to visit the preceding match.

While the process is running, Ctrl-C requests a normal terminal interrupt for
the process group without cancelling the surrounding agent turn. Ctrl-K force
stops the process group if it does not respond. Escape closes only the
inspector. Shell tools do not accept keyboard input: commands that require an
interactive prompt must use non-interactive flags instead.

Process output is intentionally ephemeral and bounded. Ovim retains at most
512 KiB per process and 2 MiB across the ten most recent completed processes;
older output is marked as discarded or expired while the durable tool result
remains in conversation history.

Walkthroughs combine concept, code, and diff pages in one linear sequence.
Concept pages use a larger centered panel for an introduction, prerequisite
mental model, transition, or synthesis that does not belong to one source
range. Their body is limited by the current terminal dimensions, and the agent
must split dense material into focused semantic pages rather than truncating or
compressing it. Code pages keep the referenced source selected in the existing
compact card. Ovim captures eligible referenced files when it accepts the
walkthrough, then validates and renders their code pages from that immutable
snapshot. Completed
walkthrough snapshots are retained for replay in a 10 MiB, oldest-first cache,
so later buffer edits, external file changes, renames, or deletions do not replace
cached code. Files of 5 MiB or larger are deliberately not retained and are read
from the current buffer or disk when their page is shown; this keeps a single
large source from displacing useful tutorials.

Diff pages show the selected change with surrounding source captured by
`read_diff`. Ovim fits this context above the explanation card while keeping the
selected additions and removals distinct. Ordinary replacements share unchanged
context; partial slices and reassigned changes use labeled before/after source
excerpts with their original line ranges. Context stays frozen on replay even
when the working file changes or is deleted. If a snapshot has no surrounding
source or the selected change fills the available space, the page shows just
the selected change. Every page aims to teach one new idea at a time and
introduce only the context needed for the next page.

Move between pages with Left/Right (or `h`/`l`). Press Space to ask about the
current page; its explanation is attached as quoted context, Enter sends,
Shift-Enter adds a line, and Escape cancels the draft. The root chat agent
answers in the walkthrough using the conversation it already built. Questions
expand into the available terminal space; use Up/Down (or `k`/`j`) or the mouse
wheel to read an answer that is longer than the card. Press Esc while reading
an answer to return to the same step; the answer keeps streaming in the
background. Press `t` to reopen that step’s thread and `[` / `]` to browse its
questions. Esc from the step dismisses the walkthrough. Questions and answers
remain in normal conversation history after the walkthrough ends, so they are
available when the agent returns to implementation. Walkthrough
questions permit read-only investigation but reject navigation, mutations,
external actions, and delegated-agent control until the answer finishes.

Drag across text in message history to select it. Releasing the mouse copies
the selection to the system clipboard; `Ctrl-Y`, `y` while history is focused,
or `Cmd-C` also copies the active selection. Without a text selection,
`Ctrl-Y` keeps copying the complete conversation.

You can drag PNG, JPEG, GIF, or WebP files from the desktop into the chat
composer. Ovim displays attached filenames above the input; press Backspace on
an empty composer to remove the most recent image. Images submitted during an
active agent round are kept together and queued for the next round. Each image
may be up to 20 MiB, with a 40 MiB limit for the pending message.

When the terminal supports image rendering, pending attachments appear above
the composer. After submission, each thumbnail moves into the user message it
was sent with. Ovim emits terminal image data only while that message's complete
thumbnail is visible, so scrolling, new chat output, or hiding the chat cannot
leave a historical image pinned over the current screen. Click a visible
thumbnail to open its larger modal preview.

Ovim automatically prefers the terminal's advertised Kitty, Sixel, or iTerm2
protocol and falls back to Unicode half-block thumbnails when no native graphics
protocol is available. Set `OVIM_IMAGE_PROTOCOL` to `kitty`, `sixel`, `iterm2`,
`halfblocks`, or `off` to override detection. `halfblocks` is the most portable
troubleshooting choice when native image placement flickers or is unstable.

Terminal drag-and-drop is handled as a pasted image path, so the same behavior
is available headlessly with `ovim paste -s SESSION '/path/to/image.png'`.

## Collaborating on Strøk vectors in the GUI

For `.strok` files, the native GUI adds a **Vector** tab that renders the
in-memory buffer with Strøk. Unsaved edits appear without an export step. The
review field appends file-specific feedback to the current AI chat draft; it
does not submit or replace the draft.

The read-only `strok_vector` tool provides `intro`, `guide`, `inspect`, and
`audit`. Source changes still use Ovim's revision-aware file tools. Install
Strøk 0.2 or newer and make sure `strok` is on the PATH used to launch Ovim:

```sh
brew install adhvfed/tap/strok
```

## API-key providers

Codex is the default hosted path. The following sections apply only when you
deliberately configure a raw API provider.

### OpenAI Key Permissions (Restricted Key)

For ovim's OpenAI integration, a restricted key only needs:

- `Model capabilities`: write/request enabled
- `List models`: optional (`None` is fine)

Everything else can stay `None` for this use case.

### 1) Set API Key Securely (No `~/.zshrc`)

ovim reads API keys from environment variables at runtime. You can inject them only when launching ovim.

### Option A: macOS Keychain + launcher script

Store the key:

```bash
read -s OPENAI_TMP
echo
security add-generic-password -a "$USER" -s ovim-openai -U -w "$OPENAI_TMP"
unset OPENAI_TMP
```

Create `~/bin/ovim-openai`:

```zsh
#!/usr/bin/env zsh
export OPENAI_API_KEY="$(security find-generic-password -a "$USER" -s ovim-openai -w)"
exec ovim "$@"
```

Make it executable:

```bash
chmod +x ~/bin/ovim-openai
```

Use it:

```bash
ovim-openai
```

### Option B: one-shot session variable

```bash
read -s OPENAI_API_KEY
export OPENAI_API_KEY
ovim
```

This keeps the key out of shell startup files.

### 2) Configure an API provider with Lua

Put this in `~/.config/ovim/init.lua`:

```lua
vim.ai.setup({
  default_profile = "openai",
  contexts = {
    selection = "openai",
    chat = "openai",
    query = "openai",
  },
  profiles = {
    openai = {
      provider = "openai",
      model = "gpt-6-luna",
      api_key_env = "OPENAI_API_KEY",
      reasoning_effort = "none",
      temperature = 0.2,
      max_tokens = 2048,
      edit_mode = "format",
      edit_format = "codeblock",
    },
  },
})
```

When a Lua profile omits `provider`, Ovim infers it from the model name. Codex
model names (`gpt-6-*`, `gpt-5.6-*`) select the Codex login unless the profile
names an API key (`api_key` or `api_key_env`) or `OPENAI_API_KEY` is set, in
which case they use the OpenAI API as older configurations did. Set `provider`
explicitly so the choice never depends on the environment.

If an Anthropic reply stops because it reached `max_tokens`, was refused, or
overflowed the context window, Ovim reports that in the chat instead of
presenting the partial reply as complete, and it never runs a tool call whose
arguments were cut off. Thinking models spend `max_tokens` on reasoning before
they answer, so the built-in `anthropic` and `anthropic_frontier` profiles use
16384; give a custom Anthropic profile a similar budget.

Built-in AI keybindings:

- Normal mode `Space Space`: chat
- Normal mode `Space ?`: read-only query
- Visual mode `Space Space`: attach selected code to chat
- AI chat `Ctrl-T`: delegated-agent and conversation-tree sidebar

## Native diff review

Open **Diff review** from the activity bar to compare Git references or the working tree.
Choose a changed file to open its patch as a read-only Ovim buffer. Use normal Ovim
motions and Visual mode to select the relevant lines, then press `<Space><Space>`.
Ovim keeps the selection highlighted and places the existing AI composer directly below
it; the selected patch and your message are sent through the normal project chat.
No external diff application or background review server is required.

For refactors, ask the agent to show how code moved between files. It first calls
`read_diff`, then uses `show_custom_diff` to pair related old and new code. Every
original addition and removal stays represented; changes the agent does not pair
remain in their original order. This changes the review presentation only.

Use **Open diff** on the chat entry to reopen the saved review. In the terminal,
select the tool result in chat history and press Enter, or click its open action.
Use `K` / `J` in either frontend to reveal surrounding captured code above /
below the current diff block, twenty lines at a time. The GUI also provides gutter
arrows without extra control rows. Expansion preserves the saved pairings and
change counts; older reviews without captured source cannot expand.

Replay uses the saved content, including after the source files change or the
chat is restored. `<leader>gd` opens the current comparison and reapplies the
saved restructuring when the comparison is verified to match, including after
switching between `ovim` and `ovim-gui`. Opening the same comparison restores it
without `--resume` or the original chat session. A match requires the resolved
base, exact patch/source mapping, and full byte fingerprints of the compared
files; mtimes and whitespace-normalized equality are not enough. Use **Remove
overlay** to see the regular diff, or **Apply overlay** to bring it back.

Refinements are written immediately to the shared application data directory
(`$XDG_DATA_HOME/ovim/diff-reviews`, normally `~/.local/share/ovim/diff-reviews` on
Linux; override with `OVIM_DIFF_REVIEWS_DIR`). Storage is private and separate
from the Git working tree. Each worktree retains up to 20 comparisons within
128 MiB, with a 32 MiB limit per saved review; a new refinement of the same
comparison replaces the previous one. Concurrent instances publish atomically.
Layout, cursor, expansion and overlay-toggle state remain local to each instance.
Older captures without byte fingerprints, truncated comparisons, unreadable
endpoints, submodules and endpoints over the 32 MiB capture limit cannot be
automatically verified; their frozen review can still be opened explicitly.

After further edits, the live diff marks the saved restructuring as unverified and
offers **View saved review**. **Return to live diff** keeps the saved arrangement
available. Undoing back to the original comparison makes it usable again on
refresh or reopening. In the terminal, `o` toggles the overlay (or returns from a
saved view), and `O` opens the saved review.

In the GUI, every file is part of one continuous diff. Scroll with the mouse or
Up/Down arrows; use Left/Right arrows to jump to the previous or next change
fragment, including changes in another file. The same navigation works in
side-by-side and unified layouts. `n` / `N` and `]c` / `[c` also jump between
changes; `]f` / `[f` jump to file or section boundaries.

Custom reviews opened by the agent or replayed from chat start in **Guided**,
where split sections and their explanations appear in the agent's order.
Opening the regular Git review starts in **Files**, even when a saved overlay
is applied. Switch views at any time.
In **Files**, when similar lines are matched at different before and after
locations, **Show moved-code matches**
adds an embedded comparison with both paths and line ranges. A match can include
edits; it does not mean the lines are identical. Switch between **Before context**
and **After context** to choose which saved surrounding code appears beside the
change. Scroll inside the comparison to inspect it. **Guided** reads all the
agent's paired sections, explanations, and remaining changes in one continuous
review; **Files** shows changes in file order. The terminal shows paired sections
with both source paths. Old-side navigation opens a labeled snapshot excerpt.
Older saved reviews and large files may have limited surrounding context.

In both the GUI and terminal curated review, press `w` (or click **Hide equal
changes** in the GUI) to hide equal paired changes, treating spaces and tabs as
insignificant. Entire equal sections disappear; real edits
inside mixed pairs stay visible. This follows the agent's pairings even across
separate hunks in **Files**, and also works in **Guided**, both layouts, navigation,
and image exports. Pairs across different files are filtered too.
Toggle it off to restore every pair; the saved review and change totals are preserved.
The terminal shows the active filter above the sections and keeps it through layout
changes, refreshes, and reopening reviews during the session.

Use **Export image** in the GUI to save the complete **Files** or **Guided** view,
including files and sections outside the viewport. The export is one dark PNG,
with the selected layout, pairings, expanded context, visible agent notes, and equal-change filter. Images include descriptions,
source paths, line numbers, change totals, and the comparison base when available.
Moved ranges appear with nearby saved context. The export records the selected
review, so an outdated saved review retains its original contents. It helps reviewers
inspect correspondence during a refactor; it does not prove semantic equivalence.
Large exports may take longer and depend on available browser memory.

Agents should use the block IDs returned by `read_diff`, rather than generating
a replacement patch. Finish edits before reading the diff; after further edits,
read a fresh snapshot. Continue reading with `snapshot_id` and `next_cursor`
until `next_cursor` is null. Like `<leader>gd`, the snapshot uses files on disk,
not unsaved buffer edits. Pairings accept an optional zero-based `offset` and `count`
on each side to select part of a block. The `pairings` array is an ordered list
of sections: use both `old` and `new` for a replacement, `old` alone for a
labelled deletion, or `new` alone for an addition. At least one side is required.
Splitting an existing block into disjoint slices lets a deleted check stand apart
from a nearby but unrelated addition. Pair lengths need not match.

A section may also include `related_to`, using the same block/range syntax.
This displays a snapshot-derived source location to explain a copy, extraction,
or deduplication. It is only a reference: it does not assign the referenced lines
again, classify code as unchanged, or establish semantic equivalence. Several
sections may reference the same source, including a range already owned by
another section. A section cannot reference its own lines.

Each pairing may include an optional `message` of up to 2,000 characters of
plain text. Use it to explain why the before and after ranges belong together
or what the reader should check. The short `label` remains the section heading.
Messages can span lines; blank messages and control characters other than tabs
and newlines are rejected. In **Guided**, an **Agent note** appears above that
pairing in both GUI layouts and in the terminal. The GUI **Notes** button or
`a` key shows and hides notes; `a` also works in the terminal. Notes start
visible when present. The control is absent when the review has no messages,
and **Files** stays the canonical code view. Hiding notes never changes the
saved comparison or its change totals.

For example, after reading the corresponding blocks:

```json
{
  "snapshot_id": "<snapshot returned by read_diff>",
  "title": "Respondent lookup cleanup",
  "pairings": [
    {
      "label": "Remove duplicate permission check",
      "old": {"block_id": "removed_10", "offset": 0, "count": 1}
    },
    {
      "label": "Move respondent lookup",
      "message": "The lookup now runs after validation so callers share one guard.",
      "old": {"block_id": "removed_10", "offset": 1, "count": 1},
      "new": {"block_id": "added_30", "offset": 0, "count": 1}
    },
    {
      "label": "Additional respondent copy",
      "new": {"block_id": "added_30", "offset": 1, "count": 1},
      "related_to": {"block_id": "removed_10", "offset": 1, "count": 1}
    }
  ]
}
```

The GUI's **Guided** view and both terminal layouts display these sections;
**Files** retains canonical file order. Every canonical added and removed line
must occur exactly once, with its original text, kind, and source path. Reusing
owned ranges, wrong-side assignments, invalid references, and altered lines are
rejected. Unassigned changes remain visible automatically. One-sided sections
stay visible with **Hide equal changes**; a reference is never an equal pairing.
Labels cannot change these rules. Binary and metadata-only changes remain visible,
and incomplete diffs exceeding the review size limit cannot be reassigned.

## Legacy `ai.toml` (Still Supported)

If you prefer TOML or need compatibility:

- macOS: `~/Library/Application Support/ovim/ai.toml`
- Linux: `~/.config/ovim/ai.toml`

```toml
default_profile = "openai"

[profiles.openai]
provider = "open_ai"
model = "gpt-6-luna"
api_key_env = "OPENAI_API_KEY"
reasoning_effort = "none"
temperature = 0.2
max_tokens = 2048
extraction = "json"
```

Important:

- Lua uses provider string `openai`
- `ai.toml` uses provider string `open_ai`

This naming difference is expected in the current parser.
