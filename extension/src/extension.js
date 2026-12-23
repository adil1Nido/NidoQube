/**
 * ScanForge IDE Extension Host & Sidebar Webview Provider.
 *
 * Bridges VS Code / Antigravity / Cursor / Windsurf UI actions to the bundled
 * Rust `scanforge` binary for local SonarQube auto-setup, scanning, highlighted
 * issue reporting, manual Git commits, GitHub PR creation, PR Checks status
 * sync, and PR Conversation report publishing.
 */
const vscode = require('vscode');
const path = require('path');
const fs = require('fs');
const { spawn, execFile } = require('child_process');

/**
 * Resolve the bundled Rust `goti-scanner` binary.
 */
function getBinaryPath(context) {
  const exeName = process.platform === 'win32' ? 'scanforge.exe' : 'scanforge';
  const bundled = path.join(context.extensionPath, 'bin', exeName);
  if (fs.existsSync(bundled)) {
    return bundled;
  }
  const devBin = path.join(context.extensionPath, '..', 'target', 'release', exeName);
  if (fs.existsSync(devBin)) {
    return devBin;
  }
  return exeName; // fallback to PATH
}

function getWorkspacePath() {
  const folders = vscode.workspace.workspaceFolders;
  if (!folders || folders.length === 0) {
    return null;
  }
  return folders[0].uri.fsPath;
}

function getDefaultProjectName() {
  const ws = getWorkspacePath();
  if (!ws) return 'my-project';
  return path.basename(ws);
}

class GotiScannerViewProvider {
  constructor(context) {
    this.context = context;
    this.view = null;
    this.lastReport = null;
  }

  resolveWebviewView(webviewView) {
    this.view = webviewView;
    webviewView.webview.options = {
      enableScripts: true,
    };
    webviewView.webview.html = this.getHtml();

    webviewView.webview.onDidReceiveMessage(async (msg) => {
      switch (msg.type) {
        case 'init':
          await this.sendInitState();
          break;
        case 'checkStatus':
          await this.checkStatus(msg.sonarUrl);
          break;
        case 'saveConfig':
          await this.saveConfig(msg.config);
          break;
        case 'autoSetup':
          await this.runAutoSetup(msg.config);
          break;
        case 'runScan':
          await this.runScan(msg.config, false);
          break;
        case 'runScanAndCommit':
          await this.runScan(msg.config, true, msg.commitMessage, msg.push);
          break;
        case 'commitReport':
          await this.runCommit(msg.config, msg.commitMessage, msg.push);
          break;
        case 'raisePr':
          await this.runRaisePr(msg.config, msg.prOptions || {});
          break;
        case 'publishConversation':
          await this.runPublishConversation(msg.config, msg.prNumber);
          break;
        case 'openReportFile':
          await this.openReportFile();
          break;
        case 'openIssueFile':
          await this.openIssueFile(msg.file, msg.line);
          break;
        case 'openExternal':
          if (msg.url) {
            vscode.env.openExternal(vscode.Uri.parse(msg.url));
          }
          break;
      }
    });
  }

  post(payload) {
    if (this.view) {
      this.view.webview.postMessage(payload);
    }
  }

  runBinSyncJson(args) {
    return new Promise((resolve) => {
      const bin = getBinaryPath(this.context);
      execFile(bin, args, { maxBuffer: 10 * 1024 * 1024 }, (err, stdout, stderr) => {
        if (err) {
          resolve({ error: stderr || err.message, stdout });
          return;
        }
        try {
          resolve({ data: JSON.parse(stdout.trim()) });
        } catch {
          resolve({ stdout: stdout.trim() });
        }
      });
    });
  }

  async sendInitState() {
    const res = await this.runBinSyncJson(['config', '--show']);
    const cfg = res.data || {
      sonar_url: 'http://localhost:9000',
      sonar_token: '',
      sonar_admin_user: 'admin',
      sonar_admin_password: 'admin',
      project_key: '',
      github_user: '',
      github_token: '',
      use_sudo: false,
    };
    if (!cfg.project_key) {
      cfg.project_key = getDefaultProjectName();
    }
    this.post({
      type: 'initState',
      config: cfg,
      workspacePath: getWorkspacePath() || '',
    });
    await this.checkStatus(cfg.sonar_url);
  }

  async checkStatus(sonarUrl) {
    const args = ['status', '--json'];
    if (sonarUrl) args.push('--url', sonarUrl);
    const res = await this.runBinSyncJson(args);
    this.post({
      type: 'statusResult',
      status: res.data || {
        reachable: false,
        status: 'OFFLINE',
        version: '',
        url: sonarUrl || 'http://localhost:9000',
      },
    });
  }

  async saveConfig(cfg) {
    const args = ['config'];
    if (cfg.sonar_url) args.push('--url', cfg.sonar_url);
    if (cfg.sonar_token !== undefined) args.push('--token', cfg.sonar_token);
    if (cfg.project_key) args.push('--project', cfg.project_key);
    if (cfg.github_user !== undefined) args.push('--github-user', cfg.github_user);
    if (cfg.github_token !== undefined) args.push('--github-token', cfg.github_token);
    if (cfg.sonar_admin_user) args.push('--admin-user', cfg.sonar_admin_user);
    if (cfg.sonar_admin_password) args.push('--admin-pass', cfg.sonar_admin_password);
    args.push('--sudo-val', cfg.use_sudo ? 'true' : 'false');

    const res = await this.runBinSyncJson(args);
    if (res.error) {
      this.post({ type: 'log', text: `Config save error: ${res.error}\n` });
    } else {
      this.post({ type: 'log', text: `Configuration saved.\n` });
      vscode.window.showInformationMessage('ScanForge: Settings saved.');
    }
  }

  streamBin(args, onReportJson, onSetupJson, onPrJson) {
    return new Promise((resolve) => {
      const bin = getBinaryPath(this.context);
      const child = spawn(bin, args, { env: process.env });

      let buffer = '';
      const handleChunk = (chunk) => {
        const text = chunk.toString();
        buffer += text;
        const lines = buffer.split('\n');
        buffer = lines.pop() || '';
        for (const line of lines) {
          if (line.startsWith('GOTI_REPORT_JSON:')) {
            try {
              const parsed = JSON.parse(line.slice('GOTI_REPORT_JSON:'.length));
              if (onReportJson) onReportJson(parsed);
            } catch {}
          } else if (line.startsWith('GOTI_JSON:')) {
            try {
              const parsed = JSON.parse(line.slice('GOTI_JSON:'.length));
              if (onSetupJson) onSetupJson(parsed);
            } catch {}
          } else if (line.startsWith('NIDOQUBE_PR_JSON:')) {
            try {
              const parsed = JSON.parse(line.slice('NIDOQUBE_PR_JSON:'.length));
              if (onPrJson) onPrJson(parsed);
            } catch {}
          } else if (line.startsWith('NIDOQUBE_COMMENT_JSON:')) {
            try {
              const parsed = JSON.parse(line.slice('NIDOQUBE_COMMENT_JSON:'.length));
              this.post({ type: 'commentResult', comment: parsed });
            } catch {}
          } else {
            this.post({ type: 'log', text: line + '\n' });
          }
        }
      };

      child.stdout.on('data', handleChunk);
      child.stderr.on('data', (chunk) => {
        this.post({ type: 'log', text: chunk.toString() });
      });
      child.on('close', (code) => {
        if (buffer.trim()) {
          this.post({ type: 'log', text: buffer + '\n' });
        }
        resolve(code === 0);
      });
      child.on('error', (err) => {
        this.post({ type: 'log', text: `Failed to spawn goti-scanner: ${err.message}\n` });
        resolve(false);
      });
    });
  }

  async runAutoSetup(cfg) {
    if (!cfg.project_key || !cfg.project_key.trim()) {
      vscode.window.showErrorMessage('ScanForge: Please enter a Project Name first.');
      return;
    }
    this.post({ type: 'busy', busy: true, label: 'Setting up local SonarQube & auto-generating token...' });
    this.post({ type: 'clearLog' });

    const args = ['setup', '--project', cfg.project_key.trim(), '--json'];
    if (cfg.sonar_url) args.push('--url', cfg.sonar_url.trim());
    if (cfg.sonar_admin_user) args.push('--admin-user', cfg.sonar_admin_user.trim());
    if (cfg.sonar_admin_password) args.push('--admin-pass', cfg.sonar_admin_password);

    const ok = await this.streamBin(args, null, (setupData) => {
      this.post({ type: 'setupComplete', data: setupData });
    });

    this.post({ type: 'busy', busy: false });
    await this.checkStatus(cfg.sonar_url);

    if (ok) {
      vscode.window.showInformationMessage('ScanForge: Local SonarQube & token ready!');
    } else {
      vscode.window.showErrorMessage('ScanForge: Setup failed. Check the output log in Goti Scanner panel.');
    }
  }

  async runScan(cfg, autoCommit, commitMessage, push) {
    const ws = getWorkspacePath();
    if (!ws) {
      vscode.window.showErrorMessage('ScanForge: Open a workspace folder first.');
      return;
    }
    if (!cfg.project_key || !cfg.project_key.trim()) {
      vscode.window.showErrorMessage('ScanForge: Enter a Project Name first.');
      return;
    }

    await this.saveConfig(cfg);
    this.post({ type: 'busy', busy: true, label: 'Running SonarQube scan & generating full report...' });
    this.post({ type: 'clearLog' });

    const args = [
      'scan',
      '--project',
      cfg.project_key.trim(),
      '--dir',
      ws,
      '--json',
    ];
    if (cfg.sonar_url) args.push('--url', cfg.sonar_url.trim());
    if (cfg.sonar_token) args.push('--token', cfg.sonar_token.trim());
    if (cfg.use_sudo) args.push('--sudo');

    let reportData = null;
    let prData = null;
    const ok = await this.streamBin(
      args,
      (r) => {
        reportData = r;
        this.lastReport = r;
        this.post({ type: 'reportResult', report: r });
      },
      null,
      (p) => {
        prData = p;
        this.post({ type: 'prResult', pr: p });
      }
    );

    if (ok) {
      await this.sendInitState(); // refresh auto-generated token if setup ran
      const prNote = prData ? ` | Sent to PR #${prData.pr_number} Checks!` : '';
      vscode.window.showInformationMessage(
        `ScanForge: Scan complete! Quality Gate: ${reportData ? reportData.quality_gate : 'DONE'}${prNote}`
      );
      if (autoCommit) {
        await this.runCommit(cfg, commitMessage, push);
        return;
      }
    } else {
      vscode.window.showErrorMessage('ScanForge: Scan failed. Check logs in NidoQube panel.');
    }

    this.post({ type: 'busy', busy: false });
  }

  async runCommit(cfg, commitMessage, push) {
    const ws = getWorkspacePath();
    if (!ws) {
      vscode.window.showErrorMessage('ScanForge: Open a workspace folder first.');
      return;
    }
    let finalMessage = (commitMessage || '').trim();
    if (!finalMessage) {
      const prompted = await vscode.window.showInputBox({
        prompt: 'Enter your manual Git commit message (SonarQube full report & highlighted issues will be attached automatically)',
        placeHolder: 'e.g. fix: resolve validation edge case',
        ignoreFocusOut: true,
      });
      if (!prompted || !prompted.trim()) {
        vscode.window.showWarningMessage('ScanForge: Commit cancelled — manual commit message is required.');
        this.post({ type: 'busy', busy: false });
        return;
      }
      finalMessage = prompted.trim();
    }
    this.post({ type: 'busy', busy: true, label: push ? 'Committing & pushing with full report...' : 'Committing with full report...' });

    const args = [
      'commit',
      '--project',
      (cfg.project_key || getDefaultProjectName()).trim(),
      '--dir',
      ws,
      '--message',
      finalMessage,
    ];
    if (push) {
      args.push('--push');
    }
    if (cfg.github_user) args.push('--github-user', cfg.github_user.trim());
    if (cfg.github_token) args.push('--github-token', cfg.github_token.trim());
    if (cfg.sonar_url) args.push('--url', cfg.sonar_url.trim());
    if (cfg.sonar_token) args.push('--token', cfg.sonar_token.trim());

    const ok = await this.streamBin(args);
    this.post({ type: 'busy', busy: false });

    if (ok) {
      vscode.window.showInformationMessage(
        push ? 'ScanForge: Committed & pushed with full report!' : 'ScanForge: Committed with full report!'
      );
    } else {
      vscode.window.showErrorMessage('ScanForge: Git commit/push failed. Check logs.');
    }
  }

  async runRaisePr(cfg, prOpts) {
    const ws = getWorkspacePath();
    if (!ws) {
      vscode.window.showErrorMessage('ScanForge: Open a workspace folder first.');
      return;
    }

    if (prOpts.createBranch) {
      const tkt = (prOpts.ticket || '').trim().toUpperCase();
      const slug = (prOpts.branchSlug || '').trim();
      if (!tkt.startsWith('NIT-') || tkt.length <= 4) {
        vscode.window.showErrorMessage('ScanForge: Second branch segment must start with NIT- (e.g. NIT-514).');
        return;
      }
      if (!slug) {
        vscode.window.showErrorMessage('ScanForge: Enter a branch slug (3rd segment) for the new branch.');
        return;
      }
    }

    await this.saveConfig(cfg);
    this.post({ type: 'busy', busy: true, label: 'Raising PR / Posting full report to Conversation & Checks...' });

    const args = [
      'pr',
      '--project',
      (cfg.project_key || getDefaultProjectName()).trim(),
      '--dir',
      ws,
      '--base',
      (prOpts.baseBranch || 'master').trim(),
      '--json',
    ];
    if (prOpts.prTitle && prOpts.prTitle.trim()) {
      args.push('--title', prOpts.prTitle.trim());
    }
    if (prOpts.prDescription && prOpts.prDescription.trim()) {
      args.push('--description', prOpts.prDescription.trim());
    }
    if (prOpts.postConversation === false) {
      args.push('--no-conversation');
    }
    if (prOpts.createBranch) {
      args.push(
        '--create-branch',
        '--branch-type',
        (prOpts.branchType || 'fix').trim(),
        '--ticket',
        (prOpts.ticket || '').trim().toUpperCase(),
        '--branch-slug',
        (prOpts.branchSlug || '').trim()
      );
    }
    if (cfg.github_user) args.push('--github-user', cfg.github_user.trim());
    if (cfg.github_token) args.push('--github-token', cfg.github_token.trim());
    if (cfg.sonar_url) args.push('--url', cfg.sonar_url.trim());
    if (cfg.sonar_token) args.push('--token', cfg.sonar_token.trim());

    let prResult = null;
    const ok = await this.streamBin(args, null, null, (prData) => {
      prResult = prData;
      this.post({ type: 'prResult', pr: prData });
    });

    this.post({ type: 'busy', busy: false });

    if (ok && prResult) {
      const actionText = prResult.already_existed
        ? `PR #${prResult.pr_number} already open — full report posted to Conversation & Checks!`
        : `Raised PR #${prResult.pr_number} (${prResult.branch} -> ${prResult.base}) with full report in Conversation & Checks!`;
      const picked = await vscode.window.showInformationMessage(
        `ScanForge: ${actionText}`,
        'Open PR Checks',
        'Open Conversation'
      );
      if (picked === 'Open PR Checks' && prResult.checks_url) {
        vscode.env.openExternal(vscode.Uri.parse(prResult.checks_url));
      } else if (picked === 'Open Conversation' && prResult.pr_url) {
        vscode.env.openExternal(vscode.Uri.parse(prResult.pr_url));
      }
    } else {
      vscode.window.showErrorMessage('ScanForge: PR raise / check update failed. Check logs.');
    }
  }

  async runPublishConversation(cfg, prNumber) {
    const ws = getWorkspacePath();
    if (!ws) {
      vscode.window.showErrorMessage('ScanForge: Open a workspace folder first.');
      return;
    }
    await this.saveConfig(cfg);
    this.post({ type: 'busy', busy: true, label: 'Publishing full SonarQube report to PR Conversation...' });

    const args = ['comment', '--dir', ws, '--json'];
    if (cfg.project_key) args.push('--project', cfg.project_key.trim());
    if (prNumber && String(prNumber).trim()) args.push('--pr', String(prNumber).trim());
    if (cfg.github_token) args.push('--github-token', cfg.github_token.trim());
    if (cfg.sonar_url) args.push('--url', cfg.sonar_url.trim());
    if (cfg.sonar_token) args.push('--token', cfg.sonar_token.trim());

    const ok = await this.streamBin(args);
    this.post({ type: 'busy', busy: false });

    if (ok) {
      vscode.window.showInformationMessage('ScanForge: Full report published to PR Conversation!');
    } else {
      vscode.window.showErrorMessage('ScanForge: Failed to publish report to PR Conversation. Check logs.');
    }
  }

  async openReportFile() {
    const ws = getWorkspacePath();
    if (!ws) return;
    const candidates = ['scanforge-report.md', 'nidoqube-report.md', 'goti-scanner-report.md'];
    const found = candidates.map((f) => path.join(ws, f)).find((p) => fs.existsSync(p));
    if (!found) {
      vscode.window.showWarningMessage('No scanforge-report.md found yet. Run a scan first.');
      return;
    }
    const doc = await vscode.workspace.openTextDocument(found);
    await vscode.window.showTextDocument(doc, { preview: false });
  }

  async openIssueFile(relPath, line) {
    const ws = getWorkspacePath();
    if (!ws || !relPath) return;
    const fullPath = path.join(ws, relPath);
    if (!fs.existsSync(fullPath)) return;
    const doc = await vscode.workspace.openTextDocument(fullPath);
    const editor = await vscode.window.showTextDocument(doc, { preview: false });
    if (line && line > 0) {
      const pos = new vscode.Position(line - 1, 0);
      editor.selection = new vscode.Selection(pos, pos);
      editor.revealRange(new vscode.Range(pos, pos), vscode.TextEditorRevealType.InCenter);
    }
  }

  getHtml() {
    return `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="UTF-8" />
<meta name="viewport" content="width=device-width, initial-scale=1.0" />
<title>ScanForge</title>
<style>
  body {
    font-family: var(--vscode-font-family);
    color: var(--vscode-foreground);
    background: var(--vscode-sideBar-background);
    padding: 12px;
    font-size: 13px;
  }
  h2 { margin: 0 0 8px 0; font-size: 15px; display: flex; align-items: center; justify-content: space-between; }
  .badge {
    padding: 2px 8px;
    border-radius: 10px;
    font-size: 11px;
    font-weight: 600;
  }
  .badge-ok { background: #1f7a3e; color: #fff; }
  .badge-err { background: #a82525; color: #fff; }
  .badge-warn { background: #9a6700; color: #fff; }
  .card {
    background: var(--vscode-editor-background);
    border: 1px solid var(--vscode-panel-border);
    border-radius: 6px;
    padding: 10px;
    margin-bottom: 10px;
  }
  label { display: block; font-size: 11px; opacity: 0.85; margin-bottom: 4px; margin-top: 8px; }
  label:first-child { margin-top: 0; }
  input[type="text"], input[type="password"], select, textarea {
    width: 100%;
    box-sizing: border-box;
    padding: 6px 8px;
    background: var(--vscode-input-background);
    color: var(--vscode-input-foreground);
    border: 1px solid var(--vscode-input-border);
    border-radius: 4px;
    font-size: 12px;
    font-family: var(--vscode-font-family);
  }
  textarea { resize: vertical; min-height: 64px; }
  .branch-preview {
    margin-top: 6px;
    padding: 5px 7px;
    border-radius: 4px;
    background: var(--vscode-sideBar-background);
    border: 1px dashed var(--vscode-panel-border);
    font-family: var(--vscode-editor-font-family, monospace);
    font-size: 11px;
    word-break: break-all;
  }
  button {
    width: 100%;
    padding: 7px 10px;
    margin-top: 8px;
    background: var(--vscode-button-background);
    color: var(--vscode-button-foreground);
    border: none;
    border-radius: 4px;
    cursor: pointer;
    font-size: 12px;
    font-weight: 600;
  }
  button:hover { background: var(--vscode-button-hoverBackground); }
  button:disabled { opacity: 0.5; cursor: not-allowed; }
  button.secondary {
    background: var(--vscode-button-secondaryBackground);
    color: var(--vscode-button-secondaryForeground);
  }
  button.secondary:hover { background: var(--vscode-button-secondaryHoverBackground); }
  .row { display: flex; gap: 6px; align-items: center; }
  .row > button { flex: 1; }
  .checkbox-row { display: flex; align-items: center; gap: 6px; margin-top: 8px; font-size: 12px; }
  details summary { cursor: pointer; font-weight: 600; font-size: 12px; user-select: none; }
  .metrics-grid {
    display: grid;
    grid-template-columns: repeat(2, 1fr);
    gap: 6px;
    margin-top: 8px;
  }
  .metric-box {
    background: var(--vscode-sideBar-background);
    border: 1px solid var(--vscode-panel-border);
    border-radius: 4px;
    padding: 6px;
    text-align: center;
  }
  .metric-val { font-size: 16px; font-weight: 700; }
  .metric-lbl { font-size: 10px; opacity: 0.8; }
  .log-box {
    background: #111;
    color: #d4d4d4;
    font-family: var(--vscode-editor-font-family, monospace);
    font-size: 11px;
    padding: 8px;
    border-radius: 4px;
    max-height: 200px;
    overflow-y: auto;
    white-space: pre-wrap;
    word-break: break-word;
  }
  .issue-item {
    border-left: 3px solid #666;
    background: var(--vscode-sideBar-background);
    border-radius: 4px;
    padding: 6px 8px;
    margin-bottom: 6px;
    font-size: 11px;
    cursor: pointer;
  }
  .issue-item:hover { opacity: 0.92; }
  .sev-BLOCKER, .sev-CRITICAL { border-left-color: #e53935; background: rgba(229, 57, 53, 0.12); }
  .sev-MAJOR { border-left-color: #fb8c00; background: rgba(251, 140, 0, 0.12); }
  .sev-MINOR { border-left-color: #fdd835; background: rgba(253, 216, 53, 0.10); }
  .sev-INFO { border-left-color: #29b6f6; background: rgba(41, 182, 246, 0.10); }
  .sev-pill {
    display: inline-block;
    padding: 1px 5px;
    border-radius: 3px;
    font-size: 10px;
    font-weight: 700;
    margin-right: 4px;
    color: #fff;
  }
  .pill-BLOCKER, .pill-CRITICAL { background: #c62828; }
  .pill-MAJOR { background: #ef6c00; }
  .pill-MINOR { background: #b28900; }
  .pill-INFO { background: #0277bd; }
  .issues-banner {
    background: rgba(229, 57, 53, 0.18);
    border: 1px solid #e53935;
    color: var(--vscode-foreground);
    padding: 6px 8px;
    border-radius: 4px;
    font-size: 11px;
    font-weight: 600;
    margin-top: 8px;
  }
  .hidden { display: none; }
  #busyBanner {
    background: var(--vscode-statusBar-background);
    color: var(--vscode-statusBar-foreground);
    padding: 6px 8px;
    border-radius: 4px;
    margin-bottom: 8px;
    font-size: 12px;
  }
</style>
</head>
<body>
  <h2>
    <span>ScanForge</span>
    <span id="serverBadge" class="badge badge-warn">CHECKING...</span>
  </h2>

  <div id="busyBanner" class="hidden">Working...</div>

  <div id="offlineCard" class="card hidden">
    <div style="font-weight:600; margin-bottom:4px;">Local SonarQube Server Not Running</div>
    <div style="font-size:11px; opacity:0.85; margin-bottom:6px;">
      Click below to auto-start SonarQube (Docker), create your project, and auto-generate the token. You only need to enter the Project Name.
    </div>
    <button id="btnAutoSetup">Auto-Setup Local SonarQube &amp; Token</button>
  </div>

  <div class="card">
    <label for="sonarUrl">SonarQube Server URL</label>
    <div class="row">
      <input id="sonarUrl" type="text" value="http://localhost:9000" placeholder="http://localhost:9000" style="flex:1;" />
      <button id="btnRefresh" class="secondary" style="width:auto; margin-top:0; padding:6px 10px;">Check</button>
    </div>

    <label for="projectKey">Project Name / Key</label>
    <input id="projectKey" type="text" placeholder="e.g. my-project" />

    <button id="btnRunScan">Run SonarQube Scan</button>
    <button id="btnRunAndCommit" class="secondary">Run Scan + Commit with Full Report</button>
  </div>

  <div class="card">
    <details>
      <summary>Token, GitHub &amp; Advanced Settings</summary>
      <label for="sonarToken">SonarQube Token (Auto-filled on Setup)</label>
      <input id="sonarToken" type="password" placeholder="Auto-generated or paste sqp_..." />

      <label for="githubUser">GitHub Username</label>
      <input id="githubUser" type="text" placeholder="e.g. your-github-username" />

      <label for="githubToken">GitHub Personal Access Token</label>
      <input id="githubToken" type="password" placeholder="ghp_... (optional, for push)" />

      <label for="adminUser">Local Sonar Admin User (for auto-setup)</label>
      <input id="adminUser" type="text" value="admin" />

      <label for="adminPass">Local Sonar Admin Password</label>
      <input id="adminPass" type="password" value="admin" />

      <div class="checkbox-row">
        <input id="useSudo" type="checkbox" />
        <span>Use <code>sudo</code> for sonar-scanner-npm</span>
      </div>

      <button id="btnSave" class="secondary">Save Settings</button>
      <button id="btnSetupFromSettings" class="secondary">Auto-Generate Token / Setup Project</button>
    </details>
  </div>

  <div id="reportCard" class="card hidden">
    <div style="display:flex; justify-content:space-between; align-items:center;">
      <strong>Full Scan Report</strong>
      <span id="qgBadge" class="badge badge-ok">OK</span>
    </div>
    <div class="metrics-grid">
      <div class="metric-box"><div id="mBugs" class="metric-val">0</div><div class="metric-lbl">Bugs (<span id="rRel">-</span>)</div></div>
      <div class="metric-box"><div id="mVulns" class="metric-val">0</div><div class="metric-lbl">Vulnerabilities (<span id="rSec">-</span>)</div></div>
      <div class="metric-box"><div id="mSmells" class="metric-val">0</div><div class="metric-lbl">Code Smells (<span id="rMaint">-</span>)</div></div>
      <div class="metric-box"><div id="mHotspots" class="metric-val">0</div><div class="metric-lbl">Hotspots</div></div>
      <div class="metric-box"><div id="mDup" class="metric-val">0%</div><div class="metric-lbl">Duplication</div></div>
      <div class="metric-box"><div id="mLoc" class="metric-val">0</div><div class="metric-lbl">Lines (NCLOC)</div></div>
    </div>

    <div class="row" style="margin-top:6px;">
      <button id="btnOpenMd" class="secondary">Open Full Report (.md)</button>
      <button id="btnOpenDash" class="secondary">Open Dashboard</button>
    </div>

    <div id="issuesBanner" class="issues-banner hidden"></div>
    <div id="issuesList" style="margin-top:8px; max-height:240px; overflow-y:auto;"></div>
  </div>

  <div class="card">
    <strong>Manual Commit + Full Report</strong>
    <label for="commitMsg">Your Commit Message (required — full report &amp; highlighted issues attach automatically)</label>
    <input id="commitMsg" type="text" placeholder="e.g. fix: your commit message..." />
    <div class="checkbox-row">
      <input id="pushAfterCommit" type="checkbox" checked />
      <span>Push to GitHub after commit</span>
    </div>
    <button id="btnCommit" class="secondary">Commit with Full Report</button>
  </div>

  <div class="card">
    <strong>Publish Report to PR Conversation</strong>
    <div style="font-size:11px; opacity:0.85; margin-top:4px;">
      Directly posts the full <code>scanforge-report.md</code> content into your PR's <b>Conversation</b> tab.
    </div>
    <label for="convPrNum">PR Number (optional — leave blank to auto-detect open PR)</label>
    <input id="convPrNum" type="text" placeholder="e.g. 88 (or leave blank)" />
    <button id="btnPublishConv">Publish Full Report to PR Conversation</button>
    <div id="convResultBox" class="hidden" style="margin-top:8px; padding:6px 8px; border-radius:4px; background:rgba(31,122,62,0.18); border:1px solid #1f7a3e; font-size:11px;">
      <div id="convResultText" style="font-weight:600;"></div>
      <button id="btnOpenConvComment" class="secondary">Open Comment in PR Conversation</button>
    </div>
  </div>

  <div class="card">
    <strong>GitHub PR, Checks &amp; Conversation</strong>
    <div style="font-size:11px; opacity:0.85; margin-top:4px;">
      Raises a new PR (with validated <code>fix|feature|major/NIT-*/slug</code> branch option), or if a PR is already open, posts the full report to <b>Conversation</b> &amp; <b>Checks</b>.
    </div>

    <div class="checkbox-row">
      <input id="createNewBranch" type="checkbox" />
      <span>Create new branch before raising PR</span>
    </div>

    <div id="newBranchBox" class="hidden" style="margin-top:6px; padding:8px; border-radius:4px; border:1px solid var(--vscode-panel-border);">
      <label for="branchType">1. Branch Type (fix / feature / major)</label>
      <select id="branchType">
        <option value="fix">fix</option>
        <option value="feature">feature</option>
        <option value="major">major</option>
      </select>

      <label for="branchTicket">2. Ticket ID (must start with NIT-)</label>
      <input id="branchTicket" type="text" placeholder="e.g. NIT-514" />

      <label for="branchSlug">3. Branch Description / Slug</label>
      <input id="branchSlug" type="text" placeholder="e.g. incoming-service-fix-large-payloads" />

      <div id="branchPreview" class="branch-preview">Preview: fix/NIT-XXX/your-slug</div>
    </div>

    <label for="prBase">Base Branch</label>
    <input id="prBase" type="text" value="master" placeholder="master or main" />

    <label for="prTitle">PR Title</label>
    <input id="prTitle" type="text" placeholder="e.g. fix(NIT-514): short summary of changes" />

    <label for="prDesc">PR Description</label>
    <textarea id="prDesc" placeholder="Describe the problem &amp; fix... (Full SonarQube report attaches automatically)"></textarea>

    <div class="checkbox-row">
      <input id="postConversation" type="checkbox" checked />
      <span>Post full SonarQube report to PR <b>Conversation</b></span>
    </div>

    <button id="btnRaisePr">Raise PR / Post to Conversation &amp; Checks</button>
    <div id="prResultBox" class="hidden" style="margin-top:8px; padding:6px 8px; border-radius:4px; background:rgba(31,122,62,0.18); border:1px solid #1f7a3e; font-size:11px;">
      <div id="prResultText" style="font-weight:600;"></div>
      <div class="row" style="margin-top:4px;">
        <button id="btnOpenPrChecks" class="secondary">Open PR Checks</button>
        <button id="btnOpenPr" class="secondary">Open Conversation</button>
      </div>
    </div>
  </div>

  <div class="card">
    <strong>Rust Engine Output</strong>
    <div id="logBox" class="log-box">Ready.</div>
  </div>

<script>
  const vscode = acquireVsCodeApi();
  let dashboardUrl = 'http://localhost:9000';
  let lastPrUrl = '';
  let lastPrChecksUrl = '';
  let lastConvCommentUrl = '';

  const el = (id) => document.getElementById(id);

  function readConfig() {
    return {
      project_key: el('projectKey').value.trim(),
      sonar_url: el('sonarUrl').value.trim() || 'http://localhost:9000',
      sonar_token: el('sonarToken').value.trim(),
      github_user: el('githubUser').value.trim(),
      github_token: el('githubToken').value.trim(),
      sonar_admin_user: el('adminUser').value.trim() || 'admin',
      sonar_admin_password: el('adminPass').value || 'admin',
      use_sudo: el('useSudo').checked
    };
  }

  function setBusy(busy, label) {
    el('busyBanner').classList.toggle('hidden', !busy);
    if (label) el('busyBanner').textContent = label;
    ['btnRunScan', 'btnRunAndCommit', 'btnAutoSetup', 'btnCommit', 'btnSetupFromSettings', 'btnRaisePr', 'btnPublishConv'].forEach((id) => {
      if (el(id)) el(id).disabled = busy;
    });
  }

  el('btnRunScan').addEventListener('click', () => {
    vscode.postMessage({ type: 'runScan', config: readConfig() });
  });
  el('btnRunAndCommit').addEventListener('click', () => {
    vscode.postMessage({
      type: 'runScanAndCommit',
      config: readConfig(),
      commitMessage: el('commitMsg').value,
      push: el('pushAfterCommit').checked
    });
  });
  el('btnAutoSetup').addEventListener('click', () => {
    vscode.postMessage({ type: 'autoSetup', config: readConfig() });
  });
  el('btnSetupFromSettings').addEventListener('click', () => {
    vscode.postMessage({ type: 'autoSetup', config: readConfig() });
  });
  el('btnSave').addEventListener('click', () => {
    vscode.postMessage({ type: 'saveConfig', config: readConfig() });
  });
  el('btnRefresh').addEventListener('click', () => {
    vscode.postMessage({ type: 'checkStatus', sonarUrl: el('sonarUrl').value.trim() });
  });
  el('btnCommit').addEventListener('click', () => {
    vscode.postMessage({
      type: 'commitReport',
      config: readConfig(),
      commitMessage: el('commitMsg').value,
      push: el('pushAfterCommit').checked
    });
  });
  el('btnOpenMd').addEventListener('click', () => {
    vscode.postMessage({ type: 'openReportFile' });
  });
  el('btnOpenDash').addEventListener('click', () => {
    vscode.postMessage({ type: 'openExternal', url: dashboardUrl });
  });
  function updateBranchPreview() {
    const bt = el('branchType').value || 'fix';
    const tkt = (el('branchTicket').value.trim().toUpperCase()) || 'NIT-XXX';
    const rawSlug = el('branchSlug').value.trim().toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '') || 'your-slug';
    el('branchPreview').textContent = 'Preview: ' + bt + '/' + tkt + '/' + rawSlug;
  }
  el('createNewBranch').addEventListener('change', () => {
    el('newBranchBox').classList.toggle('hidden', !el('createNewBranch').checked);
    updateBranchPreview();
  });
  ['branchType', 'branchTicket', 'branchSlug'].forEach((id) => {
    el(id).addEventListener('input', updateBranchPreview);
    el(id).addEventListener('change', updateBranchPreview);
  });

  el('btnRaisePr').addEventListener('click', () => {
    vscode.postMessage({
      type: 'raisePr',
      config: readConfig(),
      prOptions: {
        baseBranch: el('prBase').value.trim() || 'master',
        prTitle: el('prTitle').value.trim(),
        prDescription: el('prDesc').value.trim(),
        postConversation: el('postConversation').checked,
        createBranch: el('createNewBranch').checked,
        branchType: el('branchType').value,
        ticket: el('branchTicket').value.trim(),
        branchSlug: el('branchSlug').value.trim()
      }
    });
  });
  el('btnOpenPrChecks').addEventListener('click', () => {
    if (lastPrChecksUrl) vscode.postMessage({ type: 'openExternal', url: lastPrChecksUrl });
  });
  el('btnOpenPr').addEventListener('click', () => {
    if (lastPrUrl) vscode.postMessage({ type: 'openExternal', url: lastPrUrl });
  });
  el('btnPublishConv').addEventListener('click', () => {
    vscode.postMessage({
      type: 'publishConversation',
      config: readConfig(),
      prNumber: el('convPrNum').value.trim()
    });
  });
  el('btnOpenConvComment').addEventListener('click', () => {
    if (lastConvCommentUrl) vscode.postMessage({ type: 'openExternal', url: lastConvCommentUrl });
  });

  window.addEventListener('message', (event) => {
    const msg = event.data;
    if (msg.type === 'initState') {
      const c = msg.config;
      el('projectKey').value = c.project_key || '';
      el('sonarUrl').value = c.sonar_url || 'http://localhost:9000';
      el('sonarToken').value = c.sonar_token || '';
      el('githubUser').value = c.github_user || '';
      el('githubToken').value = c.github_token || '';
      el('adminUser').value = c.sonar_admin_user || 'admin';
      el('adminPass').value = c.sonar_admin_password || 'admin';
      el('useSudo').checked = !!c.use_sudo;
    } else if (msg.type === 'statusResult') {
      const s = msg.status;
      const badge = el('serverBadge');
      if (s.reachable) {
        badge.textContent = 'ONLINE ' + (s.version || '');
        badge.className = 'badge badge-ok';
        el('offlineCard').classList.add('hidden');
      } else {
        badge.textContent = 'OFFLINE';
        badge.className = 'badge badge-err';
        el('offlineCard').classList.remove('hidden');
      }
    } else if (msg.type === 'setupComplete' && msg.data) {
      if (msg.data.sonar_token) el('sonarToken').value = msg.data.sonar_token;
      if (msg.data.project_key) el('projectKey').value = msg.data.project_key;
    } else if (msg.type === 'busy') {
      setBusy(msg.busy, msg.label);
    } else if (msg.type === 'clearLog') {
      el('logBox').textContent = '';
    } else if (msg.type === 'log') {
      const box = el('logBox');
      box.textContent += msg.text;
      box.scrollTop = box.scrollHeight;
    } else if (msg.type === 'commentResult' && msg.comment) {
      const cm = msg.comment;
      lastConvCommentUrl = cm.comment_url || cm.pr_url || '';
      el('convResultBox').classList.remove('hidden');
      el('convResultText').textContent = 'Full report published to PR #' + cm.pr_number + ' Conversation (' + cm.chars_posted + ' chars)!';
    } else if (msg.type === 'prResult' && msg.pr) {
      const p = msg.pr;
      lastPrUrl = p.pr_url || '';
      lastPrChecksUrl = p.checks_url || '';
      el('prResultBox').classList.remove('hidden');
      el('prResultText').textContent = p.already_existed
        ? 'PR #' + p.pr_number + ' already open — SonarQube status posted to PR Checks!'
        : 'PR #' + p.pr_number + ' raised & SonarQube status posted to PR Checks!';
    } else if (msg.type === 'reportResult' && msg.report) {
      const r = msg.report;
      dashboardUrl = r.dashboard_url || el('sonarUrl').value;
      el('reportCard').classList.remove('hidden');
      const qg = el('qgBadge');
      qg.textContent = r.quality_gate || 'DONE';
      qg.className = 'badge ' + (r.quality_gate === 'OK' ? 'badge-ok' : r.quality_gate === 'ERROR' ? 'badge-err' : 'badge-warn');
      el('mBugs').textContent = r.bugs;
      el('mVulns').textContent = r.vulnerabilities;
      el('mSmells').textContent = r.code_smells;
      el('mHotspots').textContent = r.security_hotspots;
      el('mDup').textContent = r.duplicated_lines_density + '%';
      el('mLoc').textContent = r.ncloc;
      el('rRel').textContent = r.reliability_rating;
      el('rSec').textContent = r.security_rating;
      el('rMaint').textContent = r.maintainability_rating;

      const list = el('issuesList');
      const banner = el('issuesBanner');
      list.innerHTML = '';
      const rank = { BLOCKER: 0, CRITICAL: 1, MAJOR: 2, MINOR: 3, INFO: 4 };
      const sorted = (r.issues || []).slice().sort((a, b) => (rank[a.severity] ?? 9) - (rank[b.severity] ?? 9));
      if (sorted.length > 0) {
        const critCount = sorted.filter((x) => x.severity === 'BLOCKER' || x.severity === 'CRITICAL').length;
        banner.textContent = 'Highlighted Issues: ' + sorted.length + ' open (' + critCount + ' Blocker/Critical) — click an issue to open file';
        banner.classList.remove('hidden');
        sorted.slice(0, 40).forEach((i) => {
          const div = document.createElement('div');
          div.className = 'issue-item sev-' + (i.severity || 'INFO');
          const pill = document.createElement('span');
          pill.className = 'sev-pill pill-' + (i.severity || 'INFO');
          pill.textContent = i.severity || 'INFO';
          const title = document.createElement('strong');
          title.textContent = i.component + (i.line ? ':' + i.line : '');
          const msgDiv = document.createElement('div');
          msgDiv.style.marginTop = '3px';
          msgDiv.textContent = i.message;
          div.appendChild(pill);
          div.appendChild(title);
          div.appendChild(msgDiv);
          div.addEventListener('click', () => {
            vscode.postMessage({ type: 'openIssueFile', file: i.component, line: i.line });
          });
          list.appendChild(div);
        });
      } else {
        banner.classList.add('hidden');
        list.innerHTML = '<div style="font-size:11px; opacity:0.8;">No open issues found.</div>';
      }
    }
  });

  vscode.postMessage({ type: 'init' });
</script>
</body>
</html>`;
  }
}

function activate(context) {
  const provider = new GotiScannerViewProvider(context);
  context.subscriptions.push(
    vscode.window.registerWebviewViewProvider('scanforgeView', provider, {
      webviewOptions: { retainContextWhenHidden: true },
    })
  );

  context.subscriptions.push(
    vscode.commands.registerCommand('scanforge.openPanel', () => {
      vscode.commands.executeCommand('workbench.view.extension.scanforge-container');
    }),
    vscode.commands.registerCommand('scanforge.runScan', () => {
      vscode.commands.executeCommand('workbench.view.extension.scanforge-container');
    }),
    vscode.commands.registerCommand('scanforge.autoSetup', () => {
      vscode.commands.executeCommand('workbench.view.extension.scanforge-container');
    }),
    vscode.commands.registerCommand('scanforge.raisePr', () => {
      vscode.commands.executeCommand('workbench.view.extension.scanforge-container');
    })
  );
}

function deactivate() {}

module.exports = { activate, deactivate };
