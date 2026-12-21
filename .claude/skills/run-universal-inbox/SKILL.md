---
name: run-universal-inbox
description: Launch the Universal Inbox stack (Postgres, Redis, API, web) in the current worktree, log in as a seeded test user with agent-browser, screenshot a page, compare it with the ui-design-system previews, then stop everything. USE WHEN verify a web change, screenshot the app, run the app, check a page in the real UI, confirm a UI change works.
---

# `run-universal-inbox`

Verifies a web change in the real app: start the stack in this worktree, screenshot the changed
page, compare it with the design system, and leave nothing running. Tests and type checks don't
catch a broken layout; this does.

Run every command from the worktree root, wrapped in `devenv shell --` so the per-worktree ports
apply (outside it, commands fall back to the default ports and hit another worktree's stack).
Shell variables (`EMAIL`, `API_PORT`, `DX_SERVE_PORT`, `S`) don't survive between separate agent
Bash calls: run the steps in one call, or set them again with the same commands.

## Inputs

- **Route** of the changed page, from `web/src/route.rs`: `/` (inbox), `/synced-tasks`,
  `/settings`, `/security`... Ask if unclear.
- **Output path** for the screenshot: a scratch path outside the repo (e.g. the session
  scratchpad), never a tracked file.

## 1. Check the tools

```bash
just ai-doctor
```

Stop if it fails: it prints how to install what is missing.

## 2. Start the stores and seed a user

```bash
devenv shell -- just run-detached
devenv shell -- just api ensure-db
devenv shell -- just api generate-user
EMAIL=$(devenv shell -- just api list-users | rg -o 'alex\.morgan\+[0-9a-f]{8}@universal-inbox\.com' | tail -1)
```

The seeding log can show the email as `[redacted-email]`; `list-users` prints it in full. Every
generated user has every integration connected, the same sample notifications and tasks, and the
password `test-password-123456`, so any of them will do.

## 3. Start the API and the web app

`ui-web` rewrites the backend port in `web/Dioxus.toml`, so save the file first (it may hold an
edit of the change under test):

```bash
cp web/Dioxus.toml "<scratch dir>/Dioxus.toml.before"
devenv shell -- just start ui-api
devenv shell -- just start ui-web
export API_PORT=$(devenv shell -- printenv API_PORT)
export DX_SERVE_PORT=$(devenv shell -- printenv DX_SERVE_PORT)
timeout 270 bash -c 'until curl -sf "http://localhost:$API_PORT/ping" | rg -q healthy; do sleep 5; done'
timeout 270 bash -c 'until [ "$(curl -s -o /dev/null -w "%{http_code}" "http://localhost:$DX_SERVE_PORT/")" = 200 ]; do sleep 5; done'
```

Both waits fit in one 10-minute Bash call. A cold build of both takes several minutes in a fresh
worktree. If a wait times out (exit 124),
read `devenv shell -- just logs ui-api` (or `ui-web`): if it is still compiling, run the wait
again; if it failed, go to step 6 and report the error. If the page still shows old code
after an edit, the `dx serve` watcher missed it: `devenv shell -- just stop ui-web`, then start it
again.

## 4. Screenshot the page

Use a session of your own, so you never drive another agent's browser:

```bash
S=$(agent-browser session id --scope worktree --prefix universal-inbox)
agent-browser --session "$S" open "http://localhost:$DX_SERVE_PORT/login"
agent-browser --session "$S" wait "input[name='email']"
agent-browser --session "$S" fill "input[name='email']" "$EMAIL"
agent-browser --session "$S" fill "input[name='password']" test-password-123456
agent-browser --session "$S" click "button[type='submit']"
agent-browser --session "$S" wait "#notifications-page"
agent-browser --session "$S" eval "localStorage.setItem('color-theme', 'light')"
agent-browser --session "$S" open "http://localhost:$DX_SERVE_PORT<route>"
agent-browser --session "$S" wait 2000
agent-browser --session "$S" screenshot --full "<output path>"
agent-browser --session "$S" close
```

Headless Chrome follows the host theme, so the app may open dark: the `color-theme` line pins
light mode, which the design-system previews use. Set it to `dark` to check the dark theme.

To check a state that needs clicks first (a menu, a preview), `agent-browser --session "$S" snapshot`
lists the elements with refs you can click before the screenshot.

## 5. Compare with the design system

Read the screenshot, then the matching reference in `.claude/skills/ui-design-system/`:

- the whole app: `preview/ui-kit-app.png`
- a component: `preview/<component>.html` (`notification-row`, `sidebar-nav`, `buttons`,
  `tags-chips`, `integration-card`, `form-controls`...). Screenshot it the same way:
  `agent-browser --session "$S" open "file://$PWD/.claude/skills/ui-design-system/preview/<component>.html"`.

Look for wrong colors, spacing, type or radii, broken alignment, overflow and missing states. It is
a judgment call, not a pixel diff: report what differs and whether the change caused it.

## 6. Stop everything (always, also after a failure)

```bash
agent-browser --session "$S" close
devenv shell -- just down
cp "<scratch dir>/Dioxus.toml.before" web/Dioxus.toml
devenv shell -- just status
pgrep -af "dx serve|universal-inbox-api|agent-browser" || echo "nothing left running"
```

`just status` failing with "No process manager is running" is the expected result. `ui-web`
rewrites the backend port in `web/Dioxus.toml`: the copy puts back the file as it was before the
run. If `pgrep` still lists a process of this worktree, stop it before you report.

## 7. Report

Give the screenshot path (or attach it in the Inbox), what you compared it with, and the
differences you found. Per `.claude/rules/frontend.md`, a web change cites this screenshot before
its issue is closed.
