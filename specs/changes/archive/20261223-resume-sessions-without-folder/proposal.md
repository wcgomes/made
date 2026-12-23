# Proposal: Resume Sessions Whose Folder Is Gone

## Intent
Sessions often outlive their worktree. The programs still open them, but Made dimmed such rows and refused to. Made should open them and keep following where the program goes.

## Scope
Opening, restarting and showing a listed session whose folder no longer exists, on Local and on SSH hosts: `Open Workspace Session Resume` of `made-ui-ux` and SSH-11 and SSH-12 of `ssh-remote-workspaces`.

## Non-goals
Recreating folders or worktrees, choosing another folder for the session, and opening sessions whose folder exists but is not readable.

## Approach
The program starts in the home folder with its usual resume arguments. The session's folder stays the explorer root, shown as gone, until the program reports another folder.

## Decision index
- **Start in the home folder:** chosen by the user over the nearest existing parent, which can be a meaningless folder and made Grok Build and Antigravity CLI ask for folder trust.
- **Row at full strength with a warning on the path:** chosen by the user over the dimmed row, which reads as disabled.
- **The start folder is not a navigation:** programs report it at once, which would replace the message that the folder is gone. Consequence accepted: a Grok Build session that goes first to the home folder is not followed there.
- **A folder removed while the program runs is out of scope:** the tab behaves as any other tab whose folder is removed.
- **Tooltips up to about 560px wide:** asked for by the user, so that common worktree paths fit one line; workspace tabs share the form and the width.
- **Unreadable folders stay refused:** the user asked only for folders that no longer exist.
- **A folder that comes back:** Retry shows it. Made also shows it when the program enters it again. Over SSH a report equal to the program's last one asks the server nothing, so that a missing folder causes no endless requests, and an OpenCode session needs Retry.
