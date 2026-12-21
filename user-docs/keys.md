# Keys

Ovim keeps Vim's keys. This page lists what ovim adds on top. `<Space>` is the
leader (`:set mapleader=,` changes it).

## Editing

| Key | Action |
|---|---|
| `gqip` / `gqq` | Reflow the paragraph or current line. In Visual mode, `gq` reflows the selection. |
| `J` / `gJ` | Join lines with normal spacing or remove just the line breaks |
| `]p` / `[p` | Put yanked lines below or above, matching the current indentation |
| `&` | Repeat the last substitution on this line without its flags |
| `g&` | Apply the last replacement across the file using the last search and substitution flags |

Use `:[range]left [indent]`, `:[range]center [width]`, or `:[range]right [width]`
to align lines. Set a mark on a line with `:42ka` and return to it with `'a`.

## Language server

| Key | Action |
|---|---|
| `K` | Hover documentation (evaluates the expression while debugging) |
| `gd` | Go to definition |
| `<C-g>` | Go to definition in a new tab (`:q` returns) |
| `gD` / `gri` | Go to implementation |
| `gy` / `grt` | Go to type definition |
| `gR` / `grr` | Find references |
| `grn` | Rename the symbol under the cursor |
| `gra` / `<Space>ca` | Code actions |
| `<Space>e` | Show the diagnostic at the cursor |
| `<Space>i` | Organize imports |
| `<Space>cf` | Format the document (`:format`) |
| `<Space>o` | Document outline |
| `<Space>S` | Workspace symbols |
| `<Space>ci` / `<Space>co` | Incoming / outgoing calls |
| `<Space>th` | Type hierarchy |
| `<Space>cl` / `<Space>cL` | Run / debug the code lens on this line |
| `<Space>lm` | Language server manager |

## Search

| Key | Action |
|---|---|
| `<Space>sf` | Find files |
| `<Space>sg` | Live grep |
| `<Space>sb` | Open buffers |
| `<Space>sh` | Recent files in this project |
| `<Space>sS` | Workspace symbols (live query) |
| `<Space>sd` | Problems: every diagnostic, by file |
| `<Space>sr` | Replace in files |

## Git

| Key | Action |
|---|---|
| `<Space>gd` | Branch diff review (`:GitDiff`) |
| `<Space>gf` | Fetch the review's base branch |
| `<Space>gg` | Changed files (`:GitStatus`) |
| `<Space>gs` / `<Space>gu` | Stage / unstage the hunk under the cursor |
| `<Space>gS` / `<Space>gU` | Stage / unstage the file |
| `<Space>gc` / `<Space>gC` | Commit / amend |
| `<Space>gl` / `<Space>gL` | History of the file / of the current line |
| `<Space>gm…` | Merge conflicts: `n`/`p` next/previous, `o` ours, `t` theirs, `b` both, `x` neither |
| `gb` / `gB` | Blame details for the line / that commit's diff |

The gutter marks lines added (`+`), changed (`~`) and removed (`-`) since the
pull base; `:set signbase=head` shows only uncommitted changes. See
`:help signbase`.

## Run, debug and test

| Key | Action |
|---|---|
| `<Space>rr` / `<Space>rd` | Run / debug what is at the cursor |
| `<Space>rl` | Rerun the last run or debug session |
| `<Space>rc` / `<Space>rC` | Pick a run configuration to run / debug |
| `<Space>rs` | Stop |
| `<Space>rt` / `<Space>rf` | Toggle / focus the run console |
| `<Space>db` | Toggle a breakpoint |
| `<Space>dc` | Continue, or start debugging |
| `<Space>dn` / `<Space>di` / `<Space>do` | Step over / into / out |
| `<Space>dI` | Smart step into (pick the call) |
| `<Space>dw` / `<Space>dW` | Add a watch / a field watchpoint |
| `<Space>dE` | Toggle break on exceptions |
| `<Space>dk` / `<Space>dj` | Select the caller / callee frame |
| `<Space>dv` / `<Space>df` | Toggle / focus the debug panels |
| `<Space>ds` | Stop the session |
| `<Space>tn` / `<Space>tf` / `<Space>ta` | Test nearest / file / suite |
| `<Space>ti` | Run impacted tests |
| `<Space>td` / `<Space>tD` | Debug the nearest test / the file's tests |
| `<Space>tl` / `<Space>tv` | Rerun the last test / jump to it |
| `<Space>tt` / `<Space>to` | Open or close the test panel / open raw test output |
| `<Space>tw` | Turn test watch on or off (run impacted tests on save) |

## AI

| Key | Action |
|---|---|
| `<Space><Space>` | AI chat |
| `<Space>?` | Ask a read-only question |

## Help

| Key | Action |
|---|---|
| `:help {topic}` | Open a page, or jump to an option, command or key |
| `K` (in help) | Follow the topic, option or link under the cursor |
| `:q` (in help) | Close the help tab |
