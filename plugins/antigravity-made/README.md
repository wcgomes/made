# antigravity-made

Made's native session-status plugin for Antigravity CLI (`agy`).

It runs the shipped `made-antigravity-status` hook asynchronously on `SessionStart`, `PreInvocation`, `PostInvocation`, `PreToolUse`, `PostToolUse`, and `Stop`, recording only bounded metadata (`ts`, `conversation_id`, `root_conversation_id`, `event`, derived `status`, `cwd`, and process ancestry `pids`) into Made's private per-user event log (`<data_dir>/antigravity/status.jsonl`).

Prompt content, transcripts, model names, and tool arguments or results are never written. The hook prints nothing to stdout or stderr and always exits 0.

To uninstall manually:

```sh
agy plugin uninstall antigravity-made
```
