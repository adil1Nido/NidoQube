//! Git operations and GitHub Pull Request / Checks / Conversation integration.
//!
//! Provides manual commit creation with highlighted SonarQube issue summaries,
//! validated `<fix|feature|major>/<NIT-*>/<slug>` branch creation, GitHub PR
//! creation, Commit Status updates (shown in the PR Checks tab), and direct
//! publishing of full Markdown reports to the PR Conversation tab.

use crate::config::GotiConfig;
use crate::report::{render_markdown, FullReport};
use serde::Serialize;
use std::path::Path;
use std::process::Command;

/// Result returned after raising a PR or syncing Checks on an existing PR.
#[derive(Debug, Serialize)]
pub struct PrResult {
    pub pr_number: u64,
    pub pr_url: String,
    pub checks_url: String,
    pub already_existed: bool,
    pub status_posted: bool,
    pub comment_posted: bool,
    pub branch: String,
    pub base: String,
}

/// Stages workspace changes + report, commits with the user's manual message
/// plus the highlighted SonarQube summary, and optionally pushes to GitHub.
pub fn commit_with_report(
    cfg: &GotiConfig,
    workspace_dir: &Path,
    custom_message: Option<&str>,
    report: Option<&FullReport>,
    push: bool,
) -> Result<String, String> {
    let add = Command::new("git")
        .current_dir(workspace_dir)
        .args(["add", "-A"])
        .output()
        .map_err(|e| format!("Failed to run git add: {}", e))?;

    if !add.status.success() {
        return Err(format!(
            "git add failed: {}",
            String::from_utf8_lossy(&add.stderr)
        ));
    }

    let title = match custom_message.map(|m| m.trim()).filter(|m| !m.is_empty()) {
        Some(m) => m.to_string(),
        None => {
            return Err(
                "Manual commit message is required. Please enter your commit message.".to_string(),
            );
        }
    };

    let body = if let Some(r) = report {
        let mut sorted_issues = r.issues.clone();
        sorted_issues.sort_by_key(|i| match i.severity.as_str() {
            "BLOCKER" => 0,
            "CRITICAL" => 1,
            "MAJOR" => 2,
            "MINOR" => 3,
            "INFO" => 4,
            _ => 5,
        });

        let mut issues_block = String::new();
        if sorted_issues.is_empty() {
            issues_block.push_str("  - None (0 open issues)\n");
        } else {
            for i in sorted_issues.iter().take(20) {
                let loc = match i.line {
                    Some(l) => format!("{}:{}", i.component, l),
                    None => i.component.clone(),
                };
                issues_block.push_str(&format!(
                    "  * [{}][{}] {} -> {} ({})\n",
                    i.severity, i.issue_type, loc, i.message, i.rule
                ));
            }
            if sorted_issues.len() > 20 {
                issues_block.push_str(&format!(
                    "  ... and {} more issue(s) (see nidoqube-report.md)\n",
                    sorted_issues.len() - 20
                ));
            }
        }

        let mut hotspots_block = String::new();
        if !r.hotspots.is_empty() {
            hotspots_block.push_str("\n[HIGHLIGHTED SECURITY HOTSPOTS]\n");
            for h in r.hotspots.iter().take(10) {
                let loc = match h.line {
                    Some(l) => format!("{}:{}", h.component, l),
                    None => h.component.clone(),
                };
                hotspots_block.push_str(&format!(
                    "  * [{}] {} -> {}\n",
                    h.vulnerability_probability, loc, h.message
                ));
            }
        }

        format!(
            "{}\n\n\
            ================ SCANFORGE FULL REPORT ================\n\
            Project: {} | Quality Gate: {}\n\
            Bugs: {} ({}) | Vulnerabilities: {} ({}) | Code Smells: {} ({})\n\
            Security Hotspots: {} | Duplication: {}% | Coverage: {}% | NCLOC: {}\n\n\
            [HIGHLIGHTED ISSUES ({})]\n\
            {}{}\n\
            Full Report File: scanforge-report.md\n\
            Dashboard: {}\n\
            ======================================================",
            title,
            r.project_key,
            r.quality_gate,
            r.bugs,
            r.reliability_rating,
            r.vulnerabilities,
            r.security_rating,
            r.code_smells,
            r.maintainability_rating,
            r.security_hotspots,
            r.duplicated_lines_density,
            r.coverage,
            r.ncloc,
            sorted_issues.len(),
            issues_block,
            hotspots_block,
            r.dashboard_url
        )
    } else {
        format!(
            "{}\n\nIncludes SonarQube report: nidoqube-report.md",
            title
        )
    };

    let commit = Command::new("git")
        .current_dir(workspace_dir)
        .args(["commit", "-m", &body])
        .output()
        .map_err(|e| format!("Failed to run git commit: {}", e))?;

    if !commit.status.success() {
        let stderr = String::from_utf8_lossy(&commit.stderr);
        let stdout = String::from_utf8_lossy(&commit.stdout);
        return Err(format!(
            "git commit failed: {} {}",
            stdout.trim(),
            stderr.trim()
        ));
    }

    let mut summary = String::from_utf8_lossy(&commit.stdout).trim().to_string();

    if push {
        push_to_github(cfg, workspace_dir)?;
        summary.push_str("\nPushed to remote successfully.");
    }

    Ok(summary)
}

pub fn push_to_github(cfg: &GotiConfig, workspace_dir: &Path) -> Result<(), String> {
    let branch = get_current_branch(workspace_dir)?;
    let remote_url = get_origin_url(workspace_dir)?;

    if !cfg.github_user.trim().is_empty() && !cfg.github_token.trim().is_empty() {
        if let Some(rest) = remote_url
            .strip_prefix("https://")
            .or_else(|| remote_url.strip_prefix("http://"))
        {
            let clean_rest = match rest.split_once('@') {
                Some((_, after)) => after,
                None => rest,
            };
            let auth_url = format!(
                "https://{}:{}@{}",
                cfg.github_user.trim(),
                cfg.github_token.trim(),
                clean_rest
            );
            let push_out = Command::new("git")
                .current_dir(workspace_dir)
                .args(["push", "-u", &auth_url, &branch])
                .output()
                .map_err(|e| format!("Failed to push to GitHub: {}", e))?;

            if !push_out.status.success() {
                let err = String::from_utf8_lossy(&push_out.stderr)
                    .replace(cfg.github_token.trim(), "***");
                return Err(format!("git push failed: {}", err.trim()));
            }
            return Ok(());
        }
    }

    let push_out = Command::new("git")
        .current_dir(workspace_dir)
        .args(["push", "-u", "origin", &branch])
        .output()
        .map_err(|e| format!("Failed to push to origin: {}", e))?;

    if !push_out.status.success() {
        return Err(format!(
            "git push failed: {}",
            String::from_utf8_lossy(&push_out.stderr).trim()
        ));
    }

    Ok(())
}

#[derive(Debug, Serialize)]
pub struct CommentResult {
    pub pr_number: u64,
    pub comment_url: String,
    pub pr_url: String,
    pub chars_posted: usize,
}

fn load_report_markdown(workspace_dir: &Path, report: Option<&FullReport>) -> Result<String, String> {
    if let Some(r) = report {
        return Ok(render_markdown(r));
    }
    for name in ["scanforge-report.md", "nidoqube-report.md", "goti-scanner-report.md"] {
        let p = workspace_dir.join(name);
        if let Ok(content) = std::fs::read_to_string(&p) {
            if !content.trim().is_empty() {
                return Ok(content);
            }
        }
    }
    Err("No report found. Run a SonarQube scan first to generate nidoqube-report.md.".to_string())
}

fn clamp_github_comment(md: &str) -> String {
    const MAX_LEN: usize = 64000;
    if md.len() <= MAX_LEN {
        return md.to_string();
    }
    let mut end = MAX_LEN;
    while !md.is_char_boundary(end) && end > 0 {
        end -= 1;
    }
    format!(
        "{}\n\n---\n> ⚠️ Report truncated to fit GitHub's 65,536-character comment limit. See full `nidoqube-report.md` in the repository.",
        &md[..end]
    )
}

/// Directly publish the full SonarQube report markdown content into a GitHub PR's Conversation tab.
/// Uses `pr_number_opt` if provided, otherwise auto-detects the open PR for the current branch.
pub fn publish_report_to_pr_conversation(
    cfg: &GotiConfig,
    workspace_dir: &Path,
    pr_number_opt: Option<u64>,
    report: Option<&FullReport>,
) -> Result<CommentResult, String> {
    let remote_url = get_origin_url(workspace_dir)?;
    let (owner, repo) = parse_github_owner_repo(&remote_url)?;
    let token = resolve_github_token(cfg)?;
    let raw_md = load_report_markdown(workspace_dir, report)?;
    let comment_body = clamp_github_comment(&raw_md);

    let (pr_number, pr_url) = if let Some(num) = pr_number_opt {
        (
            num,
            format!("https://github.com/{}/{}/pull/{}", owner, repo, num),
        )
    } else {
        let branch = get_current_branch(workspace_dir)?;
        let list_url = format!(
            "https://api.github.com/repos/{}/{}/pulls?head={}:{}&state=open",
            owner, repo, owner, branch
        );
        let (code, body) = github_api("GET", &list_url, &token, None)?;
        if code != 200 {
            return Err(format!("GitHub API list PRs failed (HTTP {}): {}", code, body));
        }
        let prs: Vec<serde_json::Value> = serde_json::from_str(&body)
            .map_err(|e| format!("Invalid JSON from GitHub PRs API: {}", e))?;
        let pr = prs.first().ok_or_else(|| {
            format!(
                "No open PR found for branch '{}'. Enter a PR number manually or raise a PR first.",
                branch
            )
        })?;
        let num = pr.get("number").and_then(|v| v.as_u64()).unwrap_or(0);
        let url = pr
            .get("html_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        (num, url)
    };

    println!(
        "[scanforge] Publishing full report ({} chars) to PR #{} Conversation...",
        comment_body.len(),
        pr_number
    );

    let comment_url = format!(
        "https://api.github.com/repos/{}/{}/issues/{}/comments",
        owner, repo, pr_number
    );
    let payload = serde_json::json!({ "body": comment_body });
    let (cm_code, cm_body) = github_api("POST", &comment_url, &token, Some(&payload.to_string()))?;
    if cm_code != 201 {
        return Err(format!(
            "Failed to post comment to PR #{} Conversation (HTTP {}): {}",
            pr_number, cm_code, cm_body
        ));
    }

    let html_url = serde_json::from_str::<serde_json::Value>(&cm_body)
        .ok()
        .and_then(|v| v.get("html_url").and_then(|u| u.as_str()).map(|s| s.to_string()))
        .unwrap_or_else(|| pr_url.clone());

    println!(
        "[scanforge] Published full report to PR #{} Conversation: {}",
        pr_number, html_url
    );

    Ok(CommentResult {
        pr_number,
        comment_url: html_url,
        pr_url,
        chars_posted: comment_body.len(),
    })
}

/// Validate and create a new branch matching `<fix|feature|major>/<NIT-*>/<slug>`.
pub fn create_validated_branch(
    workspace_dir: &Path,
    branch_type: &str,
    ticket: &str,
    slug: &str,
) -> Result<String, String> {
    let btype = branch_type.trim().to_lowercase();
    if btype != "fix" && btype != "feature" && btype != "major" {
        return Err(format!(
            "Invalid branch type '{}'. Must be 'fix', 'feature', or 'major'.",
            branch_type
        ));
    }

    let tkt = ticket.trim().to_uppercase();
    if !tkt.starts_with("NIT-") || tkt.len() <= 4 {
        return Err(format!(
            "Invalid ticket '{}'. Second segment must start with 'NIT-' (e.g. NIT-514).",
            ticket
        ));
    }

    let clean_slug: String = slug
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");

    if clean_slug.is_empty() {
        return Err("Branch slug (3rd segment) cannot be empty.".to_string());
    }

    let full_branch = format!("{}/{}/{}", btype, tkt, clean_slug);
    println!("[scanforge] Creating & switching to branch '{}'...", full_branch);

    let out = Command::new("git")
        .current_dir(workspace_dir)
        .args(["checkout", "-b", &full_branch])
        .output()
        .map_err(|e| format!("Failed to run git checkout -b: {}", e))?;

    if !out.status.success() {
        // If branch already exists locally, switch to it
        let switch = Command::new("git")
            .current_dir(workspace_dir)
            .args(["checkout", &full_branch])
            .output()
            .map_err(|e| format!("Failed to switch to branch '{}': {}", full_branch, e))?;
        if !switch.status.success() {
            return Err(format!(
                "Failed to create/switch branch '{}': {}",
                full_branch,
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    }

    Ok(full_branch)
}

/// Raise a GitHub PR if none exists for the current branch, OR if a PR is already open,
/// post the SonarQube scan check directly into the PR's Checks section + full report in Conversation.
pub fn raise_or_update_pr_checks(
    cfg: &GotiConfig,
    workspace_dir: &Path,
    base_branch: &str,
    pr_title: Option<&str>,
    pr_description: Option<&str>,
    post_conversation_report: bool,
    new_branch: Option<(&str, &str, &str)>,
    report: Option<&FullReport>,
) -> Result<PrResult, String> {
    if let Some((btype, ticket, slug)) = new_branch {
        create_validated_branch(workspace_dir, btype, ticket, slug)?;
    }

    let branch = get_current_branch(workspace_dir)?;
    let sha = get_head_sha(workspace_dir)?;
    let remote_url = get_origin_url(workspace_dir)?;
    let (owner, repo) = parse_github_owner_repo(&remote_url)?;
    let token = resolve_github_token(cfg)?;
    let base = if base_branch.trim().is_empty() {
        "master"
    } else {
        base_branch.trim()
    };

    // 1. Check if an open PR already exists for this branch
    let list_url = format!(
        "https://api.github.com/repos/{}/{}/pulls?head={}:{}&state=open",
        owner, repo, owner, branch
    );
    let (code, body) = github_api("GET", &list_url, &token, None)?;
    if code != 200 {
        return Err(format!("GitHub API list PRs failed (HTTP {}): {}", code, body));
    }

    let existing_prs: Vec<serde_json::Value> = serde_json::from_str(&body)
        .map_err(|e| format!("Invalid JSON from GitHub PRs API: {}", e))?;

    let report_md = clamp_github_comment(
        &load_report_markdown(workspace_dir, report)
            .unwrap_or_else(|_| "NidoQube SonarQube scan report attached.".to_string()),
    );

    let (pr_number, pr_url, already_existed) = if let Some(pr) = existing_prs.first() {
        let num = pr.get("number").and_then(|v| v.as_u64()).unwrap_or(0);
        let url = pr
            .get("html_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        println!(
            "[scanforge] Existing open PR #{} found ({}). Sending report to PR Checks & Conversation...",
            num, url
        );
        (num, url, true)
    } else {
        // Ensure branch is pushed before raising PR
        push_to_github(cfg, workspace_dir)?;

        let title = pr_title
            .map(|t| t.trim())
            .filter(|t| !t.is_empty())
            .map(|t| t.to_string())
            .unwrap_or_else(|| get_last_commit_subject(workspace_dir).unwrap_or_else(|_| branch.clone()));

        let pr_body = match pr_description.map(|d| d.trim()).filter(|d| !d.is_empty()) {
            Some(desc) => format!("{}\n\n---\n\n{}", desc, report_md),
            None => report_md.clone(),
        };

        let create_url = format!("https://api.github.com/repos/{}/{}/pulls", owner, repo);
        let payload = serde_json::json!({
            "title": title,
            "head": branch,
            "base": base,
            "body": pr_body
        });
        println!(
            "[scanforge] Raising new PR '{}' ({} -> {})...",
            title, branch, base
        );
        let (ccode, cbody) = github_api("POST", &create_url, &token, Some(&payload.to_string()))?;
        if ccode != 201 {
            return Err(format!(
                "Failed to raise PR (HTTP {}): {}",
                ccode, cbody
            ));
        }
        let created: serde_json::Value = serde_json::from_str(&cbody)
            .map_err(|e| format!("Invalid JSON from create PR API: {}", e))?;
        let num = created.get("number").and_then(|v| v.as_u64()).unwrap_or(0);
        let url = created
            .get("html_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        println!("[scanforge] PR #{} created: {}", num, url);
        (num, url, false)
    };

    // 2. Post Commit Status so it appears directly in the PR's "Checks" tab!
    let status_url = format!(
        "https://api.github.com/repos/{}/{}/statuses/{}",
        owner, repo, sha
    );
    let (state, desc, target_url) = if let Some(r) = report {
        let blocker_crit = r
            .issues
            .iter()
            .filter(|i| i.severity == "BLOCKER" || i.severity == "CRITICAL")
            .count();
        let st = if r.quality_gate == "ERROR" || blocker_crit > 0 {
            "failure"
        } else {
            "success"
        };
        let d = format!(
            "QG: {} | Bugs: {} | Vulns: {} | Smells: {} | Hotspots: {}",
            r.quality_gate, r.bugs, r.vulnerabilities, r.code_smells, r.security_hotspots
        );
        let turl = if r.dashboard_url.starts_with("http://") || r.dashboard_url.starts_with("https://") {
            Some(r.dashboard_url.clone())
        } else {
            None
        };
        (st, d, turl)
    } else {
        ("success", "NidoQube local SonarQube scan completed".to_string(), None)
    };

    let mut status_payload = serde_json::json!({
        "state": state,
        "context": "ScanForge / SonarQube Scan",
        "description": desc
    });
    if let Some(t) = target_url {
        status_payload["target_url"] = serde_json::Value::String(t);
    }

    let (scode, sbody) = github_api(
        "POST",
        &status_url,
        &token,
        Some(&status_payload.to_string()),
    )?;
    let status_posted = scode == 201;
    if status_posted {
        println!(
            "[scanforge] Posted check status '{}' to PR #{} Checks tab (commit {})!",
            state, pr_number, &sha[..7.min(sha.len())]
        );
    } else {
        println!(
            "[scanforge] Warning: could not post commit status (HTTP {}): {}",
            scode, sbody
        );
    }

    // 3. Post the FULL SonarQube report into the PR Conversation tab when enabled
    let mut comment_posted = false;
    if post_conversation_report && pr_number > 0 {
        let comment_url = format!(
            "https://api.github.com/repos/{}/{}/issues/{}/comments",
            owner, repo, pr_number
        );
        let comment_payload = serde_json::json!({ "body": report_md });
        match github_api("POST", &comment_url, &token, Some(&comment_payload.to_string())) {
            Ok((201, _)) => {
                comment_posted = true;
                println!(
                    "[scanforge] Posted full SonarQube report content to PR #{} Conversation tab.",
                    pr_number
                );
            }
            Ok((cm_code, cm_body)) => {
                println!(
                    "[scanforge] Warning: could not post Conversation comment on PR #{} (HTTP {}): {}",
                    pr_number, cm_code, cm_body
                );
            }
            Err(e) => {
                println!(
                    "[scanforge] Warning: failed to post Conversation comment on PR #{}: {}",
                    pr_number, e
                );
            }
        }
    }

    let checks_url = format!("{}/checks", pr_url.trim_end_matches('/'));
    Ok(PrResult {
        pr_number,
        pr_url,
        checks_url,
        already_existed,
        status_posted,
        comment_posted,
        branch,
        base: base.to_string(),
    })
}

/// Automatically called after `nidoqube scan`:
/// If an open PR already exists for the current branch, posts the SonarQube status
/// into the PR's Checks tab and posts the full report comment. Does NOT create a new PR.
pub fn sync_existing_pr_checks(
    cfg: &GotiConfig,
    workspace_dir: &Path,
    report: &FullReport,
) -> Result<Option<PrResult>, String> {
    let branch = match get_current_branch(workspace_dir) {
        Ok(b) => b,
        Err(_) => return Ok(None),
    };
    let sha = match get_head_sha(workspace_dir) {
        Ok(s) => s,
        Err(_) => return Ok(None),
    };
    let remote_url = match get_origin_url(workspace_dir) {
        Ok(u) => u,
        Err(_) => return Ok(None),
    };
    let (owner, repo) = match parse_github_owner_repo(&remote_url) {
        Ok(p) => p,
        Err(_) => return Ok(None),
    };
    let token = match resolve_github_token(cfg) {
        Ok(t) => t,
        Err(_) => {
            println!("[scanforge] Skipping auto PR Checks sync (no GitHub token configured).");
            return Ok(None);
        }
    };

    let list_url = format!(
        "https://api.github.com/repos/{}/{}/pulls?head={}:{}&state=open",
        owner, repo, owner, branch
    );
    let (code, body) = github_api("GET", &list_url, &token, None)?;
    if code != 200 {
        return Ok(None);
    }
    let existing_prs: Vec<serde_json::Value> = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    let pr = match existing_prs.first() {
        Some(p) => p,
        None => {
            println!(
                "[scanforge] No open PR found for branch '{}'. Use 'Raise PR' to create one.",
                branch
            );
            return Ok(None);
        }
    };

    let pr_number = pr.get("number").and_then(|v| v.as_u64()).unwrap_or(0);
    let pr_url = pr
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let base = pr
        .get("base")
        .and_then(|b| b.get("ref"))
        .and_then(|r| r.as_str())
        .unwrap_or("master")
        .to_string();

    println!(
        "[scanforge] Open PR #{} detected for branch '{}'! Auto-sending SonarQube report to PR Checks...",
        pr_number, branch
    );

    let status_url = format!(
        "https://api.github.com/repos/{}/{}/statuses/{}",
        owner, repo, sha
    );
    let blocker_crit = report
        .issues
        .iter()
        .filter(|i| i.severity == "BLOCKER" || i.severity == "CRITICAL")
        .count();
    let state = if report.quality_gate == "ERROR" || blocker_crit > 0 {
        "failure"
    } else {
        "success"
    };
    let desc = format!(
        "QG: {} | Bugs: {} | Vulns: {} | Smells: {} | Hotspots: {}",
        report.quality_gate,
        report.bugs,
        report.vulnerabilities,
        report.code_smells,
        report.security_hotspots
    );
    let mut status_payload = serde_json::json!({
        "state": state,
        "context": "ScanForge / SonarQube Scan",
        "description": desc
    });
    if report.dashboard_url.starts_with("http://") || report.dashboard_url.starts_with("https://") {
        status_payload["target_url"] = serde_json::Value::String(report.dashboard_url.clone());
    }

    let (scode, _) = github_api(
        "POST",
        &status_url,
        &token,
        Some(&status_payload.to_string()),
    )?;
    let status_posted = scode == 201;

    let report_md = clamp_github_comment(&render_markdown(report));
    let mut comment_posted = false;
    if pr_number > 0 {
        let comment_url = format!(
            "https://api.github.com/repos/{}/{}/issues/{}/comments",
            owner, repo, pr_number
        );
        let comment_payload = serde_json::json!({ "body": report_md });
        match github_api("POST", &comment_url, &token, Some(&comment_payload.to_string())) {
            Ok((201, _)) => {
                comment_posted = true;
                println!(
                    "[scanforge] Posted full SonarQube report to PR #{} Conversation tab!",
                    pr_number
                );
            }
            Ok((cm_code, cm_body)) => {
                println!(
                    "[scanforge] Warning: PR #{} Conversation comment failed (HTTP {}): {}",
                    pr_number, cm_code, cm_body
                );
            }
            Err(e) => {
                println!("[scanforge] Warning: PR #{} Conversation comment error: {}", pr_number, e);
            }
        }
    }

    let checks_url = format!("{}/checks", pr_url.trim_end_matches('/'));
    if status_posted {
        println!(
            "[scanforge] SonarQube check ('{}') added to PR #{} Checks tab: {}",
            state, pr_number, checks_url
        );
    }

    Ok(Some(PrResult {
        pr_number,
        pr_url,
        checks_url,
        already_existed: true,
        status_posted,
        comment_posted,
        branch,
        base,
    }))
}

fn github_api(
    method: &str,
    url: &str,
    token: &str,
    json_body: Option<&str>,
) -> Result<(u16, String), String> {
    let mut cmd = Command::new("curl");
    cmd.args([
        "-sS",
        "--max-time",
        "20",
        "-X",
        method,
        "-H",
        "Accept: application/vnd.github+json",
        "-H",
        &format!("Authorization: Bearer {}", token),
        "-H",
        "X-GitHub-Api-Version: 2022-11-28",
        "-H",
        "User-Agent: ScanForge-Scanner",
        "-w",
        "\n%{http_code}",
    ]);

    if let Some(body) = json_body {
        cmd.args(["-H", "Content-Type: application/json", "-d", body]);
    }
    cmd.arg(url);

    let output = cmd
        .output()
        .map_err(|e| format!("Failed to call GitHub API via curl: {}", e))?;

    if !output.status.success() {
        return Err(format!(
            "GitHub API request failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let (resp_body, code_str) = match stdout.rsplit_once('\n') {
        Some((b, c)) => (b.to_string(), c.trim()),
        None => (String::new(), stdout.trim()),
    };
    let code = code_str.parse::<u16>().unwrap_or(0);
    Ok((code, resp_body))
}

fn resolve_github_token(cfg: &GotiConfig) -> Result<String, String> {
    if !cfg.github_token.trim().is_empty() {
        return Ok(cfg.github_token.trim().to_string());
    }
    // Fallback to logged-in `gh auth token`
    if let Ok(out) = Command::new("gh").args(["auth", "token"]).output() {
        if out.status.success() {
            let tok = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !tok.is_empty() {
                return Ok(tok);
            }
        }
    }
    Err(
        "GitHub token is required for raising PR / posting PR Checks. Add your GitHub Personal Access Token in NidoQube Settings (or login via `gh auth login`)."
            .to_string(),
    )
}

fn get_current_branch(workspace_dir: &Path) -> Result<String, String> {
    let out = Command::new("git")
        .current_dir(workspace_dir)
        .args(["branch", "--show-current"])
        .output()
        .map_err(|e| format!("Failed to get current branch: {}", e))?;
    let branch = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if branch.is_empty() {
        return Err("Detached HEAD state — checkout a branch first.".to_string());
    }
    Ok(branch)
}

fn get_head_sha(workspace_dir: &Path) -> Result<String, String> {
    let out = Command::new("git")
        .current_dir(workspace_dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .map_err(|e| format!("Failed to get HEAD SHA: {}", e))?;
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if sha.is_empty() {
        return Err("Could not determine HEAD commit SHA.".to_string());
    }
    Ok(sha)
}

fn get_last_commit_subject(workspace_dir: &Path) -> Result<String, String> {
    let out = Command::new("git")
        .current_dir(workspace_dir)
        .args(["log", "-1", "--pretty=%s"])
        .output()
        .map_err(|e| format!("Failed to get commit subject: {}", e))?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn get_origin_url(workspace_dir: &Path) -> Result<String, String> {
    let out = Command::new("git")
        .current_dir(workspace_dir)
        .args(["remote", "get-url", "origin"])
        .output()
        .map_err(|e| format!("Failed to get origin URL: {}", e))?;
    let url = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if url.is_empty() {
        return Err("No git 'origin' remote found.".to_string());
    }
    Ok(url)
}

fn parse_github_owner_repo(remote_url: &str) -> Result<(String, String), String> {
    let cleaned = remote_url.trim().trim_end_matches(".git");
    // Handle https://github.com/owner/repo or https://user@github.com/owner/repo
    if let Some(idx) = cleaned.find("github.com/") {
        let rest = &cleaned[idx + "github.com/".len()..];
        let mut parts = rest.split('/');
        if let (Some(owner), Some(repo)) = (parts.next(), parts.next()) {
            return Ok((owner.to_string(), repo.to_string()));
        }
    }
    // Handle git@github.com:owner/repo
    if let Some(idx) = cleaned.find("github.com:") {
        let rest = &cleaned[idx + "github.com:".len()..];
        let mut parts = rest.split('/');
        if let (Some(owner), Some(repo)) = (parts.next(), parts.next()) {
            return Ok((owner.to_string(), repo.to_string()));
        }
    }
    Err(format!(
        "Could not parse GitHub owner/repo from remote URL: {}",
        remote_url
    ))
}
