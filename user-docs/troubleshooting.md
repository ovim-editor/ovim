# Troubleshooting

## Sessions not found

Symptoms:

- `Session '<name>' not found`
- `ovim session list` shows no sessions

Checks:

- Ensure you started headless with `--headless --session <name>`.
- Verify the session dir:
  - macOS: `~/Library/Caches/ovim/sessions`
  - Linux: `~/.cache/ovim/sessions`
- If you set `OVIM_SESSION_DIR`, make sure your tooling uses the same location.

## LSP not working

First, check language detection/LSP configuration (no session required):

```bash
ovim lsp check path/to/file.ext
ovim lsp check path/to/file.ext --verbose
```

Then, for a running headless session:

```bash
ovim lsp status -s dev
ovim lsp wait -s dev --timeout 30000
```

Common causes:

- LSP server not installed / not on `PATH`
- Wrong project root (adjust `root_markers` in `languages.toml`)
- Large project indexing delay (wait for readiness)

## Codex sign-in or repeated 401 errors

Check that the current Codex CLI is on Ovim's PATH with `codex --version`.
Run `codex login status` in the same environment. If needed, run `codex login`
or choose a Codex profile in Ovim and follow the sign-in prompt.

In an SSH session, `Enter` uses device-code sign-in instead: open the URL shown
by Ovim on your local computer and enter the one-time code. The remote machine
does not need a browser and you do not need to forward the Codex localhost OAuth
port. Press `D` to select this flow explicitly, or `B` to use the localhost
browser callback when you have already arranged access to it. If an
organization disables device-code authorization, Ovim reports that policy and
keeps browser sign-in available.

To switch accounts, finish active turns, close Ovim, then run `codex logout`
and `codex login`. This also changes the account used by the CLI. Ovim 1.23
ignores the old `ovim/codex-auth.json` file. Keep that file private and
do not copy tokens into either application.

If a model is unavailable, update the CLI and check the models enabled for
your account. API profiles use their own credentials and billing.

## Logs & debug mode

If something “mysteriously” fails (or the UI gets corrupted), the first thing to grab is the log files.

Default locations:

- macOS: `~/Library/Caches/ovim/ovim.log` and `~/Library/Caches/ovim/lsp.log`
- Linux: `~/.cache/ovim/ovim.log` and `~/.cache/ovim/lsp.log`

Overrides:

- `XDG_CACHE_HOME` changes the base cache dir on most systems.

Useful env vars:

- `OVIM_DEBUG=1` enables extra app debug logging.
- `OVIM_LSP_DEBUG=1` enables verbose LSP debug logging (can be noisy).
