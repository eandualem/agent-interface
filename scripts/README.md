# Repository scripts

These scripts automate work in this repository: preparing native sources,
packaging, keeping build output small, the Linux checks and the installer's
tests. They are written in Python because Rust has no scripts.

This folder holds the only Python in the repository. None of it ships in the app
or its packages, and neither the app nor `install.sh` runs Python.

| Script | What it does |
|---|---|
| `prepare-native.py` | Fetches the pinned Ghostty source, applies `native/ghostty.patch`, checks the result and prints its folder under `.native/`. Run it after cloning or changing native inputs. |
| `sweep_target.py` | Runs the checks every commit needs (`cargo fmt --check`, `cargo clippy`, a build and the tests) and deletes every build artifact the cycle did not use, so `target/` keeps only the latest build. |
| `package.py` | Builds the optimized app for this computer and packs it with its notices into an installable archive and checksum in `dist/`. |
| `test-linux-desktop.py` | Opens the real Linux window in a disposable Xvfb desktop and checks it, with private library, home and tmux state. CI runs it. |
| `test-linux-onboarding.py` | Clicks through first run in a private Linux desktop against a stand-in Agent Backbone. `test-linux-desktop.py` runs it. |
| `test-linux-reorder.py` | Drags a tab and a workspace in a private Linux desktop and checks the order stored in `layouts.db`. `test-linux-desktop.py` runs it. |
| `test-linux-documents.py` | Renders a retained Document in a disposable Xvfb desktop with WebKit's sandbox on. CI runs it. |
| `test-linux-connections.py` | Opens the Connections pane's sample data in a disposable Xvfb desktop and captures it, so a change to the pane can be looked at. `test-linux-desktop.py` runs it. |
| `test-linux-access.py` | Opens the Access pane against the roster crate's access fixtures in a disposable Xvfb desktop, makes a refused and a granted change, takes a browser back and makes a new one, and captures the list, an agent's detail, both changes, the requests, the browsers, a browser's detail and the new browser before and after it is saved. `test-linux-desktop.py` runs it. |
| `test-linux-agents.py` | Captures the agents tree in the panel and the new pane, and Connections opened from a connection row, against a stand-in profile with agents on three machines. `test-linux-desktop.py` runs it. |
| `test-linux-lists.py` | Opens the Documents and Sheets lists against a stand-in profile with pinned, archived and read items, checks each list state (cards, table, filters, archived view, empty states, Undo, the archive question), opens a pinned document and checks that a picture of its page is kept and shown on its card, checks in a wide window that the bar, the content and the footer share one column and that the two rows over an opened document run from edge to edge, and captures them for comparing with the design. `test-linux-desktop.py` runs it. |
| `test-linux-interactions.py` | Checks that the Interactions view follows a window resize in a disposable Xvfb desktop. `test-linux-desktop.py` runs it. |
| `test-linux-plans.py` | Draws agent plans against Agent Backbone's plans fixtures in a disposable Xvfb desktop and checks navigation, levels, failed reads and empty states. |
| `test-linux-responses.py` | Reads response fixtures in the Responses inbox in a disposable Xvfb desktop: the Unread list, an answer with its blocks and plan item, pinning, archiving with Undo, All, a long question, the Archived list, and the bar, the content and the footer on one column in a wide window. `test-linux-desktop.py` runs it. |
| `test-linux-waiting.py` | Answers the Decisions fixtures in Waiting on You in a disposable Xvfb desktop: an option, a note, details, one submission with a refused answer, the history, the empty queue, and the bar, the content and the footer on one column in a wide window. `test-linux-desktop.py` runs it. |
| `accepted_terms.py` | Returns a `[terms]` table accepting the current `TERMS_VERSION` from `crates/core/src/lib.rs`, used by tests that open past the terms screen. |
| `linux_smoke.py` | Shared isolated environment, stand-in `backbone` profile server, library, OCR command, one-column and edge-to-edge checks and cleanup helpers for the Linux smoke checks. |
| `tests/test_install.py` | Tests `install.sh` with inert archives in private home folders. |
| `tests/test_sweep_target.py` | Tests which artifacts `sweep_target.py` keeps. |
| `tests/fixtures/fake_backbone.py` | A stand-in for the Agent Backbone service, used by the Linux checks. |

Run the script tests with:

```sh
python3 -B -m unittest discover -s scripts/tests -v
```

The commands for building, testing and packaging are in
[Contributing](../CONTRIBUTING.md).
