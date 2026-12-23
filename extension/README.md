# ScanForge — Rust-Powered Local SonarQube Scanner & GitHub PR Checks

**ScanForge** is a fast, **Rust-powered** IDE extension and CLI that brings **100% free local SonarQube Community Edition scanning**, **severity-highlighted issue reports**, **manual Git commits**, and **automated GitHub PR Raise, PR Checks, and PR Conversation reporting** directly into **VS Code, Antigravity IDE, Cursor, Windsurf, and VSCodium**.

No paid SonarQube Developer Edition, no paid CI runners, and no manual token copy-pasting required.

---

## Key Features

### 1. Local SonarQube Auto-Setup & Auto-Token
- Enter your **SonarQube Server URL** (defaults to `http://localhost:9000`) and **Project Name**.
- If local SonarQube is offline, click **Auto-Setup Local SonarQube & Token** — ScanForge automatically starts `sonarqube:community` via Docker, waits for `/api/system/status` to become `UP`, creates your project, and generates & saves a SonarQube token automatically.

### 2. Fast Rust Scan Engine & Isolated Working Directory
- Runs `sonar-scanner-npm` (with automatic fallback to `sonar-scanner` or `npx --yes @sonar/scan`).
- Uses an isolated user-owned working directory (`~/.scanforge/work/<project>`) so you never hit root-owned `.scannerwork` permission errors and never clutter your Git repository.

### 3. Severity-Highlighted Full Reports (`scanforge-report.md`)
- Waits for SonarQube's Compute Engine background task to complete, then fetches:
  - **Quality Gate** (`PASSED` / `FAILED`)
  - **Bugs**, **Vulnerabilities**, **Code Smells**, **Security Hotspots**
  - **Reliability, Security, and Maintainability Ratings (`A`–`E`)**
  - **Duplication %**, **Coverage %**, and **Lines of Code (NCLOC)**
  - **All Open Issues & Security Hotspots** sorted by severity (`BLOCKER` → `CRITICAL` → `MAJOR` → `MINOR` → `INFO`)
- Displays color-coded issue cards inside the IDE sidebar — **click any issue to jump directly to `file:line` in your editor**.

### 4. Manual Commit + Attached Full Report
- Prompts for your **manual commit message** as the commit title.
- Automatically stages `scanforge-report.md` and appends the full metrics summary plus highlighted issues & hotspots into the commit message body, with optional **GitHub Push**.

### 5. GitHub PR Raise, PR Checks & PR Conversation Publishing
- **Auto-Sync on Scan**: Whenever you run a scan on a branch that already has an open PR, ScanForge automatically posts a **`ScanForge / SonarQube Scan`** status directly into the PR's **Checks** tab and posts the full report to **PR Conversation**.
- **One-Click Publish to PR Conversation**: Post the complete `scanforge-report.md` content directly to any PR's **Conversation** tab (auto-detects current branch's open PR or target any PR `#`).
- **Validated Branch Creation & PR Raise**: Optionally create a new branch matching `<fix|feature|major>/<NIT-*>/<slug>` with live preview, enter your **PR Title** & **PR Description**, and raise a PR into `master`/`main` in one click.

---

## Installation

### From VSIX (Any VS Code-Compatible IDE)
1. Open **Extensions** (`Ctrl+Shift+X`) in **VS Code, Antigravity IDE, Cursor, Windsurf, or VSCodium**.
2. Click **`...`** (More Actions) → **Install from VSIX...**.
3. Select `scanforge-1.0.3.vsix`.
4. Reload the window (`Ctrl+Shift+P` → **Developer: Reload Window**).

### Via CLI
```bash
code --install-extension scanforge-1.0.3.vsix
# or: cursor --install-extension scanforge-1.0.3.vsix
```

---

## Prerequisites

| Requirement | Purpose |
| :--- | :--- |
| **Node.js 20+** | Runs `sonar-scanner-npm` / `npx @sonar/scan` |
| **Git & curl** | Git commits, pushes, and SonarQube/GitHub REST API calls |
| **Docker** *(optional)* | Used only if you click **Auto-Setup Local SonarQube** when no server is running |
| **GitHub Token or `gh` CLI** *(optional)* | Required for pushing commits, raising PRs, posting PR Checks, and PR Conversation comments |

---

## Quick Start (IDE Sidebar)

1. Click the **ScanForge** shield-radar icon in the Activity Bar.
2. Confirm your **SonarQube Server URL** (`http://localhost:9000`) and **Project Name**.
3. If SonarQube is offline, click **Auto-Setup Local SonarQube & Token**.
4. Click **Run SonarQube Scan** — watch live logs, inspect highlighted issues in the sidebar, and click any issue to jump to the exact line.
5. Enter your manual commit message and click **Commit with Full Report**.
6. Click **Publish Full Report to PR Conversation** or **Raise PR / Post to Conversation & Checks**.

---

## Standalone Rust CLI Usage

The compiled Rust binary (`target/release/scanforge`) can also be used directly from any terminal or CI script:

```bash
# Check SonarQube server status
scanforge status --url http://localhost:9000

# Auto-start local SonarQube (Docker), create project & auto-generate token
scanforge setup --project my-service

# Run SonarQube scan, write scanforge-report.md, and auto-sync existing PR Checks
scanforge scan --project my-service --dir .

# Commit with your manual message + full highlighted report (and optional push)
scanforge commit --project my-service --dir . --message "fix(NIT-514): handle large payloads" --push

# Publish full report directly to a PR's Conversation tab (auto-detects open PR or specify --pr)
scanforge comment --dir . --pr 88

# Create a validated branch & raise a PR with full report in Checks & Conversation
scanforge pr --project my-service --dir . --base master \
  --create-branch --branch-type fix --ticket NIT-514 --branch-slug fix-large-payloads \
  --title "fix(NIT-514): handle large payloads" \
  --description "Fixes payload chunking and stack overflow."

# View saved configuration
scanforge config --show
```

---

## Configuration & Security

- Settings are stored locally in `~/.scanforge/config.json` with owner-only permissions (`0600` on Unix).
- No SonarQube or GitHub tokens are ever hardcoded or committed to your repository.
- GitHub authentication uses your configured PAT or automatically falls back to `gh auth token`.

---

## Building from Source

```bash
# 1. Build optimized Rust binary
cargo build --release

# 2. Bundle binary into extension
mkdir -p extension/bin
cp target/release/scanforge extension/bin/scanforge
chmod +x extension/bin/scanforge

# 3. Package VSIX
cd extension
vsce package --out ../scanforge-1.0.3.vsix
```

---

## Author

Developed by **Sayyed Mohammad Adil**.

## License

Copyright (c) 2026 ScanForge — Developed by Sayyed Mohammad Adil. All rights reserved. See [extension/LICENSE](extension/LICENSE).
