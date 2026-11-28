# Design: git-discard-and-rich-preview

Non-normative. Guarantees live in `spec.md`; this file records reasoning, alternatives and flows that the proposal's decision index cannot carry. User decisions are recorded in the proposal's Clarifications.

## Approach

Three independent outcomes share one change because they land on the same surfaces (the file view header and the git view) and because the README update must describe them together with `explorer-editing-and-git-actions`. Each part reuses an existing mechanism instead of adding a parallel one: discards reuse the branch-write runner, its hardening and its start-and-poll remote protocol, and the explorer's trash and permanent-delete code; rendered documents reuse the SVG `Rendered`/`Source` document model, the highlighter, the bounded media decoders and the URL confirmation card; remote images reuse the update client's HTTPS stack and manual redirect handling, with a stricter destination policy.

## Significant decisions

### Overlap and archive order

The active change `explorer-editing-and-git-actions` is implemented on this branch but not archived, so six requirements this change touches exist only in its delta. Options: (a) refine that change in place, (b) wait for its archive, (c) a new change whose MODIFIED blocks start from the other delta's text. The skill refines in place only when scope does not expand; Undo, rendered documents and network images are new requirements and a new trust boundary, so (a) is out. (b) blocks the user's work on a process step. (c) is chosen, with an explicit archive order: the other change archives first, which writes its text into the realized specs, and this change's MODIFIED blocks then replace that text. The risk is drift: if the other change's text for one of the six requirements is edited before it archives, this delta would silently drop the edit at archive. The spec makes reconciliation a precondition, and `analyze` should diff each MODIFIED block's base against the current active delta.

`Source control writes limited to branches` keeps its name because the user asked to modify it and a MODIFIED block cannot rename. The name understates the allowed set; the body is normative. Renaming would need REMOVED plus ADDED of a requirement that only exists in another active delta, which is more fragile at archive than a slightly inaccurate name.

### Discard semantics

The per-section meanings are the user's. The edges are decided here:

- Partially staged files: the two rows act independently, which is what the two-sided diff already shows. Restore makes the working tree equal the index; unstage makes the index equal HEAD. Neither loses the other side.
- Staged row whose working-tree file is missing (`AD`, `MD`, a rename whose new path was deleted): unstaging drops the only copy of the staged content (it survives only as an unreachable object). Refusing would surprise; silently allowing contradicts "nothing lost". The confirmation says so instead.
- Submodule "Changes" rows: restoring a submodule pointer without recursing does nothing useful, and recursing would run checkout inside a repository Made does not own, so no Undo. Staged submodule pointers are index-only and safe to unstage.
- Intent-to-add paths (`git add -N`): the index holds an empty placeholder; restoring from it would truncate the file. No Undo.
- Untracked folders: status uses `--untracked-files=all`, so ordinary untracked folders appear as file rows and Undo removes only those files. A directory row only appears for an embedded repository; deleting it would destroy another repository's history, so it has no Undo. Folders left empty are kept because git does not track them and removing them would delete things the user never confirmed.
- Renames whose previous path is outside the explorer root: only the index changes, so both paths are unstaged; restores and deletions never touch paths outside the root.

Alternatives rejected: `git checkout HEAD -- path` for every section (destroys staged work, contradicts the user's Staged semantics); `git clean` for untracked files (bypasses the trash and the explorer's symlink-safe deletion, and is a git write the closed set does not need).

### Undo all

Undo all is the union of the per-section meanings applied to the rows confirmed. Order matters: unstaging first and restoring afterwards would restore files to HEAD and lose staged work, so restore runs first (working tree to index), then unstage (index to HEAD), leaving staged content as unstaged working-tree changes. A second Undo all would then discard those, after its own confirmation. Deleting untracked files runs last and only on the confirmed list, because unstaging a staged addition creates a new untracked file that the user never saw in "Untracked".

A failed step stops later steps because each later step changes what the user confirmed (for example, unstaging after a failed restore would leave unstaged edits mixed with formerly staged content). Completed steps cannot be rolled back without new writes, so they stay and the result says which sections were done.

When the filter gate refuses a working-tree restore, two options exist: run the other sections and report the skip, or refuse the whole Undo all. Partial runs make the dialog's promise conditional and still leave the user needing the terminal for the refused part, so the whole dialog shows the reason with only Cancel; per-row unstage and untracked deletions remain available.

Re-checking before writing: the dialog and inline confirmations can stay open while the terminal changes the repository. A hardened status re-read before the first write, and a still-untracked check right before each deletion, turn a stale confirmation into a skip instead of a wrong write. A same-user race between that check and the deletion remains (see Security considerations).

### Discard hardening

Restore and unstage use the same typed-template runner as branch writes (`Template::Write` in `crates/made-remote/src/git.rs`), so the closed write set stays enforced by type rather than by argument text, and every rule (overrides, environment scrubbing, hooks including configuration-defined ones, no submodule recursion, never killed, quit abandonment, SSH lease) applies without restating code paths. `restore` and `restore --staged` do not normally run hooks, but disabling them uniformly is cheaper than proving each git version runs none, and the user asked for identical hardening.

Filters: restore writes blobs into the working tree through smudge and process drivers. As with a switch, neutralizing a repository driver would write unfiltered content (for example LFS pointer text) and running it executes repository code, so restore takes the switch's refuse gate. Unstage writes only index entries from HEAD; the only filter exposure is a stat refresh that may run `clean`, which the status-read neutralization already handles, so unstage follows the status-read rule (neutralize, fail closed when scopes are unreadable) instead of refusing.

Paths: names come from status output, which a hostile repository controls. Passing them after `--` with literal pathspecs (`--literal-pathspecs` or `GIT_LITERAL_PATHSPECS=1`) ensures `*.txt` means that file and `:(exclude)` magic is inert. `restore` exists since git 2.23, the same floor as `switch`.

Templates (the only verb added is `restore`; `reset`, `rm --cached` and `checkout` are not used, so the scope audit keeps banning them):

- Restore working tree: `restore --worktree --` followed by literal paths (`--literal-pathspecs` on the command).
- Unstage: `restore --staged --` followed by literal paths.
- Unstage in a repository with no commits: `restore --staged --source=<empty tree> --` followed by literal paths. HEAD does not resolve there, and restoring the index from the empty tree removes the entries while leaving the working tree alone. The empty-tree id depends on the repository's object format, read with a fixed hardened read `rev-parse --show-object-format`; Made maps `sha1` to `4b825dc642cb6eb9a060e54bf8d69288fbee4904` and `sha256` to `6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321` as constants, and refuses the unstage for any other answer, so no object is written and no id is taken from repository content. Git older than 2.29 does not know `--show-object-format` and echoes the flag text back with exit status 0 (`rev-parse` prints unknown `--` options as arguments); that answer, an exact echo of the flag, means `sha1`, because only sha1 repositories existed before object-format support.
- Undo all, and any write with many paths: the same templates with `--pathspec-from-file=- --pathspec-file-nul`, the NUL-separated literal paths written to git's standard input, so names with newlines or non-UTF-8 bytes survive and no command-line length limit applies. Support for these options is probed once per git program with the hardened, read-only `restore -h`, whose usage text lists them when supported (it prints usage and exits without touching the repository), rather than inferred from a version number; where the probe fails, the paths are passed as literal operands in bounded batches, which keeps the outcome while splitting one step into several invocations.

Plain `reset` stays banned in every form even though `reset -- path` could unstage: `restore --staged` is narrower (it cannot move HEAD or a branch whatever its operands), which keeps the closed write set auditable by verb.

One write at a time: a per-tab gate shared with branch writes. Two tabs on one repository may still race; git's `index.lock` makes the second fail with git's message, which is shown, so a cross-tab lock is not needed.

### Markup pipeline

Rendering is split into a UI-neutral document model in `made-explorer` (pure, testable without egui, parsed off the UI thread) and a painter in `made-app`. Alternatives:

- Markdown: `comrak` implements CommonMark and GFM fully, including extended autolinks, footnotes and task lists, as a pure-Rust AST; `pulldown-cmark` is lighter and streaming but lacks extended autolinks (`www.`) and needs extra passes for GitHub behavior. `comrak` with default features off (no syntect, no CLI) is preferred; the bundled highlighter stays the only grammar source. `egui_commonmark` was rejected: it renders straight to egui with its own HTML handling, cannot honor the README HTML subset, and would bypass the shared highlighter, link and image policies.
- Feature gating: the Markdown parser and HTML tokenizer sit behind a non-default `markup` feature of `made-explorer`, enabled only by `made-app`, like the existing `media-decode` feature, so `made-remote` and the server companion never link them; the companion build scripts' `cargo tree` package guard gains the new crates.
- HTML: raw HTML in Markdown and `.html` files need one tolerant parser. `html5ever` with a DOM sink is spec-compliant but heavy and its reference DOM is not meant for production; `html5gum` is a WHATWG tokenizer without a tree builder. The choice is a tokenizer plus a small tolerant tree builder that knows only the allowed elements, implements the few recovery rules that matter (implied `</p>`, `</li>`, misnesting, depth cap) and degrades everything else to text. This keeps the attack surface to the subset the spec allows.
- Painting: blocks are laid out once per width into a virtualized list so a 2 MiB document scrolls without relayout of off-screen content; per-frame work is bounded.

GitHub fidelity targets the README cases that matter (centered blocks, sized images, headings with rules, lists, tables, code). Floating images (`align` on `img`) are approximated because egui has no float layout. Anchor ids follow GitHub's slug rule (lowercase, punctuation dropped, spaces to hyphens, `-1`, `-2` for duplicates).

### Fonts

The proportional UI font is Ubuntu-Light from egui's defaults, with no bold or italic face, and egui cannot synthesize weight or slant. Headings and emphasis would otherwise differ only by size or color. Bundling matching Ubuntu faces (Ubuntu Font Licence) used only by the rendered view keeps the UI typography unchanged: Bold and Bold Italic, and for italic body text Ubuntu Light Italic when the pinned upstream release has it, so emphasis keeps the Light body weight, otherwise Ubuntu Italic. They follow the terminal-font asset convention: a purpose-named folder `crates/made-app/assets/document-fonts/`, a README with a provenance table (upstream project, pinned version, release asset URL and sha256, source face, license), the upstream license texts unchanged (`LICENSE-Ubuntu`, whose Ubuntu Font Licence conditions on derivatives apply if the faces are subset or renamed, and `LICENSE-DejaVu`), embedding with `include_bytes!` so nothing is read from disk at run time, a reproducible script if subsetting is done, and an asset-audit test like `terminal_font_assets.rs`. If subsetting would make a derivative that must be renamed under the UFL, the unmodified upstream faces are bundled instead. The SVG renderer is built without text support, so shields.io-style badges, which are text on colored rectangles, would render blank; enabling `resvg` text with a font database holding only bundled fonts (a DejaVu Sans pair, already the family of the bundled terminal font) adds text without reading system or workspace fonts; `usvg` is built without its `system-fonts` and `memmap-fonts` features, so its font database can only hold the embedded bytes. That also changes the SVG file view, which is allowed because no requirement promised that SVG text is hidden.

### Image fetching

The user chose automatic loading. The fetcher is the only new outbound path, so its policy is strict:

- Destination checks happen on resolved addresses, not names, and the connection uses the checked address (a custom resolver for the existing `ureq` client), so DNS rebinding between check and connect is not possible. Every redirect hop is checked the same way and redirects are followed by hand, as the update client already does.
- No proxy: with an HTTP proxy the proxy resolves the name, so the address policy could not be enforced. Networks that require a proxy will show alternative text; supporting proxies with an allowlist was rejected as speculative.
- Request content: no cookie store, no credentials, no `Referer`, and a fixed `Made` user agent, so a third party learns the client address, the URL and that some Made client opened a document containing it. That is the accepted privacy cost of "always load" (GitHub hides it behind its image proxy, which Made does not have). A tracking pixel in a cloned repository's README will be fetched; the notice in the proposal records this.
- Address policy: the refused set is defined by the IANA IPv4 and IPv6 Special-Purpose Address Registries ("globally reachable: false"), plus multicast, broadcast and the IPv4-mapped, NAT64 (`64:ff9b::/96`, `64:ff9b:1::/48`) and 6to4 (`2002::/16`) embeddings of refused IPv4 addresses. A registry-derived table with listed test addresses is easier to audit than hand-picked ranges. Ports on the Fetch standard's bad-port list are refused, as browsers do, so an image URL cannot be aimed at SMTP or similar services; an `https` to `http` redirect is refused so a TLS origin cannot be downgraded mid-chain.
- Client: the existing `ureq` major, pinned to an exact version in `crates/made-platform/Cargo.toml` because the custom resolver uses its unversioned resolver API, with tests that fail if the API's behavior changes on upgrade. Proxy support is explicitly disabled in the agent configuration and the environment is never consulted.
- Bounds: 16 MiB counted after content decoding (so a gzip bomb stops at 16 MiB of output), 15 s end to end from the first resolution through every redirect hop and the body, at most 256 images, 256 MiB of decoded image memory and 64 MiB of downloaded bytes per document (an image served from the session cache costs no download budget), a small fixed number of concurrent fetches, and a bounded in-memory cache shared by URL, cleared at quit. Images are downscaled on decode to their displayed size and at most 2048 px per side, because a README of large screenshots would otherwise hold hundreds of MiB of full-resolution pixels; the original bytes are kept in the bounded cache so a larger display can decode again. Content is recognized by magic bytes so a server cannot route bytes into a different decoder by lying about the type.
- SSH: the client fetches, because the user's network policy and credentials live on the client and the server must not gain an outbound path driven by repository content. Local images of a remote document need a new companion read: the existing media read classifies by extension, while a document may reference an image under any name (`badge`, `logo.php`), so the protocol gains a bounded read of a regular file inside the root for rendered-document images, recognized by content on the client.

## Flow

Row discard:

1. Hover or focus shows Undo; activation enters the inline confirmation, computing the question from the section, trash usability (untracked rows, probed with the existing side-effect-free probe, `Confirm` disabled meanwhile) and the open-document state.
2. Confirm → the tab's write gate is taken (branch writes and other discards blocked) → hardened status re-read → the path must still be in its confirmed state, else skip and report.
3. Changes: hook and filter checks → restore. Staged: hook check and status-style driver neutralization → unstage. Untracked: still untracked and not ignored → trash, or permanent delete; trash found unavailable → back to step 1 with the permanent question, nothing removed.
4. Running past a reasonable time → still-running state; never killed. SSH: start request acknowledged within the RPC bound, completion by polling; connection loss → unknown outcome, status re-read after reconnect, no retry.
5. Result → live updates refresh rows; open clean views refresh, dirty views keep edits and show their notice, an open diff shows `No changes`; failure shown in the row or as one explorer-card notice.

Undo all:

1. Dialog prepares counts per section, trash usability for untracked files, hook and filter checks, and the list of open files with unsaved edits; `Undo All` is offered only when all are known and the filter check allows any restore.
2. Confirm → write gate → status re-read → per-path skip list.
3. Restore "Changes" (one hardened invocation over literal paths) → on failure stop.
4. Unstage "Staged Changes" (one invocation; both paths of renames) → on failure stop.
5. Delete confirmed "Untracked" files one by one under the explorer's deletion code; trash-unavailable files are kept.
6. One result summary per section; remote unknown outcome covers unfinished steps.

Rendered document:

1. Open Markdown or HTML → document loads as today → parse to the document model off the UI thread (keyed by document revision and root generation; stale results dropped).
2. Layout per width; images enqueue by source: local (path guard of the owning root, bounded media read locally, the bounded document-image read on the server), `data:` (type and size check), remote (fetcher).
3. Decoded images enter the cache; layout updates in place; failures show alternative text.
4. Links: web → URL card over the file view; relative → path guard → open file or reveal folder; fragment → scroll; anything else → notice.
5. Source edits re-parse with a short debounce; `Rendered` always reflects the current document.

## Architectural boundaries

- `made-remote` keeps the closed git write set (`git_branch.rs` plus a new `git_discard.rs`) and is used by both local and remote paths; the companion protocol gains discard start and status messages mirroring branch writes, and a bounded document-image read for the local images of rendered documents.
- `made-explorer` gains the UI-neutral markup model; it stays free of egui and network code.
- `made-platform` gains the image fetcher next to the update client and shares its TLS stack; it is the only crate that opens outbound connections.
- `made-app` paints the rendered view, owns the image cache and the discard UI, and wires links to the URL card and the file view.

## Security considerations

- New outbound boundary: repository content now drives network requests. Mitigations: scheme allowlist, resolve-check-connect, re-checked bounded redirects, no proxy, no ambient credentials, bounded bodies and time, content sniffing, existing bounded decoders. Residuals: client address and URLs disclosed to third parties; decoder memory-safety bugs remain in-process risks as for the image view; a public host can still be any internet service the user can reach, which is the same exposure as a browser loading a README.
- Hostile markup: no script execution, no style application, element subset, depth cap, and no element can draw outside its block, so a document cannot spoof Made's own controls or cover other content. Link targets go through the existing URL card with its anti-spoofing rules.
- Hostile repositories and discards: same defenses as branch writes, plus the restore filter gate and literal paths. Residual: a same-user process can swap an untracked path for a symlink or a tracked file between the still-untracked check and the deletion; the explorer's link-safe deletion bounds the damage to the root, matching the existing path-race residual. A second residual: a process can change a tracked file between the status re-read and `git restore`; git then restores it anyway and the edits made in that window are lost. The window is short and the same as running `git restore` in a terminal, so it is recorded rather than closed with a per-file content check.
- Permanent loss: discarding "Changes" and permanent untracked deletions cannot be undone; every such action is behind an explicit confirmation that says so, and Undo all states it before acting.
