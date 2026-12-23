//! SonarQube report retrieval and Markdown rendering.
//!
//! Polls the Compute Engine background task until completion, fetches Quality Gate
//! status, component metrics, open issues, and security hotspots from SonarQube
//! REST APIs, and writes a severity-highlighted `nidoqube-report.md` file.

use crate::config::GotiConfig;
use crate::sonar::http_request;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;

/// Single unresolved SonarQube issue (bug, vulnerability, or code smell).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SonarIssue {
    pub severity: String,
    pub issue_type: String,
    pub component: String,
    pub line: Option<u64>,
    pub message: String,
    pub rule: String,
}

/// Single SonarQube security hotspot awaiting review.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SonarHotspot {
    pub vulnerability_probability: String,
    pub component: String,
    pub line: Option<u64>,
    pub message: String,
    pub security_category: String,
}

/// Complete aggregated scan report returned to the IDE and rendered to Markdown.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FullReport {
    pub project_key: String,
    pub sonar_url: String,
    pub dashboard_url: String,
    pub quality_gate: String,
    pub bugs: String,
    pub vulnerabilities: String,
    pub code_smells: String,
    pub security_hotspots: String,
    pub duplicated_lines_density: String,
    pub coverage: String,
    pub ncloc: String,
    pub reliability_rating: String,
    pub security_rating: String,
    pub maintainability_rating: String,
    pub issues: Vec<SonarIssue>,
    pub hotspots: Vec<SonarHotspot>,
    pub report_markdown_path: String,
}

fn sonar_get(cfg: &GotiConfig, url: &str) -> Result<String, String> {
    if !cfg.sonar_token.is_empty() {
        if let Ok((200, body)) = http_request("GET", url, None, Some(&cfg.sonar_token), &[]) {
            return Ok(body);
        }
    }
    if !cfg.sonar_admin_user.is_empty() && !cfg.sonar_admin_password.is_empty() {
        if let Ok((200, body)) = http_request(
            "GET",
            url,
            Some((&cfg.sonar_admin_user, &cfg.sonar_admin_password)),
            None,
            &[],
        ) {
            return Ok(body);
        }
    }
    // Try anonymous (works on local SonarQube with forceAuthentication=false)
    let (code, body) = http_request("GET", url, None, None, &[])?;
    if code == 200 {
        Ok(body)
    } else {
        Err(format!("SonarQube API {} returned HTTP {}", url, code))
    }
}

/// Polls `/api/ce/task` until SonarQube finishes processing the uploaded scan report.
pub fn wait_for_ce_task(cfg: &GotiConfig, ce_task_id: &str) {
    let base = cfg.sonar_url.trim_end_matches('/');
    let url = format!("{}/api/ce/task?id={}", base, ce_task_id);
    println!(
        "[scanforge] Waiting for SonarQube background analysis (task {})...",
        ce_task_id
    );
    for _ in 0..45 {
        if let Ok(body) = sonar_get(cfg, &url) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
                let st = v
                    .get("task")
                    .and_then(|t| t.get("status"))
                    .and_then(|s| s.as_str())
                    .unwrap_or("");
                match st {
                    "SUCCESS" => {
                        println!("[scanforge] Background analysis finished!");
                        return;
                    }
                    "FAILED" | "CANCELED" => {
                        println!("[scanforge] Background analysis ended with status: {}", st);
                        return;
                    }
                    _ => {}
                }
            }
        }
        thread::sleep(Duration::from_secs(2));
    }
    println!("[scanforge] Continuing with latest available SonarQube data...");
}

/// Converts SonarQube numeric rating strings (`1.0`..`5.0`) to letter grades (`A`..`E`).
fn rating_letter(val: &str) -> String {
    match val {
        "1.0" | "1" => "A".to_string(),
        "2.0" | "2" => "B".to_string(),
        "3.0" | "3" => "C".to_string(),
        "4.0" | "4" => "D".to_string(),
        "5.0" | "5" => "E".to_string(),
        other if other.is_empty() => "N/A".to_string(),
        other => other.to_string(),
    }
}

pub fn fetch_and_write_report(
    cfg: &GotiConfig,
    workspace_dir: &Path,
    ce_task_id: Option<&str>,
) -> Result<FullReport, String> {
    if let Some(id) = ce_task_id {
        wait_for_ce_task(cfg, id);
    }

    let base = cfg.sonar_url.trim_end_matches('/');
    let key = &cfg.project_key;
    let dashboard_url = format!("{}/dashboard?id={}", base, key);

    // 1. Quality Gate
    let qg_url = format!("{}/api/qualitygates/project_status?projectKey={}", base, key);
    let quality_gate = sonar_get(cfg, &qg_url)
        .ok()
        .and_then(|b| serde_json::from_str::<serde_json::Value>(&b).ok())
        .and_then(|v| {
            v.get("projectStatus")
                .and_then(|p| p.get("status"))
                .and_then(|s| s.as_str())
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| "NONE".to_string());

    // 2. Measures
    let metrics_url = format!(
        "{}/api/measures/component?component={}&metricKeys=bugs,vulnerabilities,code_smells,security_hotspots,duplicated_lines_density,coverage,ncloc,reliability_rating,security_rating,sqale_rating",
        base, key
    );
    let mut metrics: HashMap<String, String> = HashMap::new();
    if let Ok(body) = sonar_get(cfg, &metrics_url) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
            if let Some(arr) = v
                .get("component")
                .and_then(|c| c.get("measures"))
                .and_then(|m| m.as_array())
            {
                for item in arr {
                    if let (Some(k), Some(val)) = (
                        item.get("metric").and_then(|x| x.as_str()),
                        item.get("value").and_then(|x| x.as_str()),
                    ) {
                        metrics.insert(k.to_string(), val.to_string());
                    }
                }
            }
        }
    }

    // 3. Issues (up to 100 unresolved)
    let issues_url = format!(
        "{}/api/issues/search?componentKeys={}&resolved=false&ps=100",
        base, key
    );
    let mut issues: Vec<SonarIssue> = Vec::new();
    if let Ok(body) = sonar_get(cfg, &issues_url) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
            if let Some(arr) = v.get("issues").and_then(|x| x.as_array()) {
                for item in arr {
                    let comp = item
                        .get("component")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .strip_prefix(&format!("{}:", key))
                        .unwrap_or(
                            item.get("component")
                                .and_then(|x| x.as_str())
                                .unwrap_or(""),
                        )
                        .to_string();
                    issues.push(SonarIssue {
                        severity: item
                            .get("severity")
                            .and_then(|x| x.as_str())
                            .unwrap_or("INFO")
                            .to_string(),
                        issue_type: item
                            .get("type")
                            .and_then(|x| x.as_str())
                            .unwrap_or("CODE_SMELL")
                            .to_string(),
                        component: comp,
                        line: item.get("line").and_then(|x| x.as_u64()),
                        message: item
                            .get("message")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                        rule: item
                            .get("rule")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                    });
                }
            }
        }
    }

    // 4. Security Hotspots (up to 100 TO_REVIEW)
    let hotspots_url = format!(
        "{}/api/hotspots/search?projectKey={}&status=TO_REVIEW&ps=100",
        base, key
    );
    let mut hotspots: Vec<SonarHotspot> = Vec::new();
    if let Ok(body) = sonar_get(cfg, &hotspots_url) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
            if let Some(arr) = v.get("hotspots").and_then(|x| x.as_array()) {
                for item in arr {
                    let comp = item
                        .get("component")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .strip_prefix(&format!("{}:", key))
                        .unwrap_or(
                            item.get("component")
                                .and_then(|x| x.as_str())
                                .unwrap_or(""),
                        )
                        .to_string();
                    hotspots.push(SonarHotspot {
                        vulnerability_probability: item
                            .get("vulnerabilityProbability")
                            .and_then(|x| x.as_str())
                            .unwrap_or("MEDIUM")
                            .to_string(),
                        component: comp,
                        line: item.get("line").and_then(|x| x.as_u64()),
                        message: item
                            .get("message")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                        security_category: item
                            .get("securityCategory")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                    });
                }
            }
        }
    }

    let get_m = |k: &str| -> String {
        metrics
            .get(k)
            .cloned()
            .unwrap_or_else(|| "0".to_string())
    };

    let md_path = workspace_dir.join("scanforge-report.md");
    let report = FullReport {
        project_key: key.clone(),
        sonar_url: base.to_string(),
        dashboard_url,
        quality_gate,
        bugs: get_m("bugs"),
        vulnerabilities: get_m("vulnerabilities"),
        code_smells: get_m("code_smells"),
        security_hotspots: get_m("security_hotspots"),
        duplicated_lines_density: metrics
            .get("duplicated_lines_density")
            .cloned()
            .unwrap_or_else(|| "0.0".to_string()),
        coverage: metrics
            .get("coverage")
            .cloned()
            .unwrap_or_else(|| "0.0".to_string()),
        ncloc: get_m("ncloc"),
        reliability_rating: rating_letter(
            metrics.get("reliability_rating").map(|s| s.as_str()).unwrap_or(""),
        ),
        security_rating: rating_letter(
            metrics.get("security_rating").map(|s| s.as_str()).unwrap_or(""),
        ),
        maintainability_rating: rating_letter(
            metrics.get("sqale_rating").map(|s| s.as_str()).unwrap_or(""),
        ),
        issues,
        hotspots,
        report_markdown_path: md_path.to_string_lossy().to_string(),
    };

    let md = render_markdown(&report);
    fs::write(&md_path, md)
        .map_err(|e| format!("Failed to write scanforge-report.md: {}", e))?;

    println!(
        "[scanforge] Full report saved to {}",
        md_path.display()
    );

    Ok(report)
}

fn severity_rank(sev: &str) -> u8 {
    match sev {
        "BLOCKER" => 0,
        "CRITICAL" => 1,
        "MAJOR" => 2,
        "MINOR" => 3,
        "INFO" => 4,
        _ => 5,
    }
}

fn severity_badge(sev: &str) -> &'static str {
    match sev {
        "BLOCKER" => "🔴 BLOCKER",
        "CRITICAL" => "🔴 CRITICAL",
        "MAJOR" => "🟠 MAJOR",
        "MINOR" => "🟡 MINOR",
        "INFO" => "🔵 INFO",
        _ => "⚪ OTHER",
    }
}

pub fn render_markdown(r: &FullReport) -> String {
    let qg_badge = match r.quality_gate.as_str() {
        "OK" => "✅ PASSED (OK)",
        "ERROR" => "❌ FAILED (ERROR)",
        other => other,
    };

    let mut sorted_issues = r.issues.clone();
    sorted_issues.sort_by_key(|i| severity_rank(&i.severity));

    let blocker_critical = sorted_issues
        .iter()
        .filter(|i| i.severity == "BLOCKER" || i.severity == "CRITICAL")
        .count();

    let mut out = String::new();
    out.push_str("# ScanForge - Full SonarQube Report\n\n");
    out.push_str(&format!("- **Project**: `{}`\n", r.project_key));
    out.push_str(&format!("- **Quality Gate**: **{}**\n", qg_badge));
    out.push_str(&format!("- **Dashboard**: {}\n\n", r.dashboard_url));

    if !sorted_issues.is_empty() || !r.hotspots.is_empty() {
        out.push_str("> [!CAUTION]\n");
        out.push_str(&format!(
            "> **HIGHLIGHTED ISSUES ALERT:** Found **{} open issue(s)** ({} Blocker/Critical) and **{} security hotspot(s)** requiring attention!\n\n",
            sorted_issues.len(),
            blocker_critical,
            r.hotspots.len()
        ));
    }

    out.push_str("## Metrics Summary\n\n");
    out.push_str("| Metric | Value | Rating |\n");
    out.push_str("| :--- | :--- | :--- |\n");
    out.push_str(&format!(
        "| Bugs | **{}** | {} |\n",
        r.bugs, r.reliability_rating
    ));
    out.push_str(&format!(
        "| Vulnerabilities | **{}** | {} |\n",
        r.vulnerabilities, r.security_rating
    ));
    out.push_str(&format!(
        "| Code Smells | **{}** | {} |\n",
        r.code_smells, r.maintainability_rating
    ));
    out.push_str(&format!(
        "| Security Hotspots | **{}** | - |\n",
        r.security_hotspots
    ));
    out.push_str(&format!(
        "| Duplicated Lines | {}% | - |\n",
        r.duplicated_lines_density
    ));
    out.push_str(&format!("| Coverage | {}% | - |\n", r.coverage));
    out.push_str(&format!("| Lines of Code (NCLOC) | {} | - |\n\n", r.ncloc));

    out.push_str(&format!(
        "## 🚨 Highlighted Issues ({})\n\n",
        sorted_issues.len()
    ));
    if sorted_issues.is_empty() {
        out.push_str("✅ No open issues detected.\n\n");
    } else {
        out.push_str("| Severity | Type | File | Line | Message | Rule |\n");
        out.push_str("| :--- | :--- | :--- | :--- | :--- | :--- |\n");
        for i in &sorted_issues {
            let line = i
                .line
                .map(|l| l.to_string())
                .unwrap_or_else(|| "-".to_string());
            let msg = i.message.replace('|', "\\|").replace('\n', " ");
            out.push_str(&format!(
                "| **{}** | {} | `{}` | {} | **{}** | `{}` |\n",
                severity_badge(&i.severity),
                i.issue_type,
                i.component,
                line,
                msg,
                i.rule
            ));
        }
        out.push('\n');
    }

    out.push_str(&format!(
        "## 🔒 Highlighted Security Hotspots ({})\n\n",
        r.hotspots.len()
    ));
    if r.hotspots.is_empty() {
        out.push_str("✅ No security hotspots to review.\n");
    } else {
        out.push_str("| Risk | Category | File | Line | Message |\n");
        out.push_str("| :--- | :--- | :--- | :--- | :--- |\n");
        for h in &r.hotspots {
            let line = h
                .line
                .map(|l| l.to_string())
                .unwrap_or_else(|| "-".to_string());
            let msg = h.message.replace('|', "\\|").replace('\n', " ");
            out.push_str(&format!(
                "| **{}** | {} | `{}` | {} | **{}** |\n",
                h.vulnerability_probability, h.security_category, h.component, line, msg
            ));
        }
    }

    out
}
