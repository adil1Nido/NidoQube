//! ScanForge CLI entry point.
//!
//! Dispatches subcommands for local SonarQube health checks, Docker auto-setup,
//! code scanning, Markdown/JSON report generation, manual Git commits, GitHub
//! PR creation/Checks sync, and PR Conversation report publishing.

mod config;
mod git_ops;
mod report;
mod sonar;

use config::{load_config, save_config};
use std::env;
use std::path::PathBuf;
use std::process;

/// Prints CLI usage and supported subcommands to stdout.
fn print_help() {
    println!(
        "scanforge v1.0.3 - Local SonarQube Auto-Setup, Scanner, Git Report & PR Checks Engine (Rust)\n\n\
         USAGE:\n\
           scanforge status [--url <url>] [--json]\n\
           scanforge setup --project <name> [--url <url>] [--admin-user <u>] [--admin-pass <p>]\n\
           scanforge scan --project <name> [--dir <path>] [--url <url>] [--token <tok>] [--sudo] [--json]\n\
           scanforge commit --project <name> [--dir <path>] --message <msg> [--push] [--github-user <u>] [--github-token <t>]\n\
           scanforge pr --project <name> [--dir <path>] [--base <branch>] [--title <title>] [--description <desc>] [--create-branch --branch-type <fix|feature|major> --ticket <NIT-*> --branch-slug <slug>] [--github-token <t>] [--json]\n\
           scanforge comment --dir <path> [--pr <number>] [--project <name>] [--github-token <t>] [--json]\n\
           scanforge config [--url <url>] [--token <tok>] [--project <name>] [--github-user <u>] [--github-token <t>] [--sudo-val <true|false>] [--show]\n"
    );
}

/// Extracts the value immediately following a CLI `--flag`, if present.
fn get_arg(args: &[String], flag: &str) -> Option<String> {
    for i in 0..args.len() {
        if args[i] == flag && i + 1 < args.len() {
            return Some(args[i + 1].clone());
        }
    }
    None
}

/// Returns true if a boolean `--flag` is present anywhere in `args`.
fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

/// Parses CLI flags, overlays them onto persisted config, and executes the requested subcommand.
fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        print_help();
        process::exit(0);
    }

    let cmd = args[1].as_str();
    let mut cfg = load_config();

    if let Some(u) = get_arg(&args, "--url") {
        if !u.trim().is_empty() {
            cfg.sonar_url = u;
        }
    }
    if let Some(t) = get_arg(&args, "--token") {
        if !t.trim().is_empty() {
            cfg.sonar_token = t;
        }
    }
    if let Some(p) = get_arg(&args, "--project") {
        if !p.trim().is_empty() {
            cfg.project_key = sonar::sanitize_project_key(&p);
        }
    }
    if let Some(gu) = get_arg(&args, "--github-user") {
        cfg.github_user = gu;
    }
    if let Some(gt) = get_arg(&args, "--github-token") {
        cfg.github_token = gt;
    }
    if let Some(au) = get_arg(&args, "--admin-user") {
        cfg.sonar_admin_user = au;
    }
    if let Some(ap) = get_arg(&args, "--admin-pass") {
        cfg.sonar_admin_password = ap;
    }
    if has_flag(&args, "--sudo") {
        cfg.use_sudo = true;
    }

    let workspace_dir = get_arg(&args, "--dir")
        .map(PathBuf::from)
        .unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

    match cmd {
        "status" => {
            let st = sonar::check_server_status(&cfg.sonar_url);
            if has_flag(&args, "--json") {
                println!("{}", serde_json::to_string(&st).unwrap_or_default());
            } else {
                println!(
                    "SonarQube ({}): {} (version: {})",
                    st.url,
                    st.status,
                    if st.version.is_empty() { "N/A" } else { &st.version }
                );
            }
        }
        "setup" => {
            let project = cfg.project_key.clone();
            match sonar::auto_setup(&mut cfg, &project) {
                Ok(token) => {
                    if has_flag(&args, "--json") {
                        let out = serde_json::json!({
                            "ok": true,
                            "project_key": cfg.project_key,
                            "sonar_url": cfg.sonar_url,
                            "sonar_token": token
                        });
                        println!("GOTI_JSON:{}", out);
                    }
                }
                Err(e) => {
                    eprintln!("[scanforge] ERROR: {}", e);
                    process::exit(1);
                }
            }
        }
        "scan" => {
            // Auto-setup if token is missing or server is offline
            let st = sonar::check_server_status(&cfg.sonar_url);
            if !st.reachable || cfg.sonar_token.trim().is_empty() {
                println!("[scanforge] Server offline or token missing. Running auto-setup...");
                let project = cfg.project_key.clone();
                if let Err(e) = sonar::auto_setup(&mut cfg, &project) {
                    eprintln!("[scanforge] Auto-setup failed: {}", e);
                    process::exit(1);
                }
            }

            let ce_task_id = match sonar::run_scanner(&cfg, &workspace_dir) {
                Ok(id) => id,
                Err(e) => {
                    eprintln!("[scanforge] Scan failed: {}", e);
                    process::exit(1);
                }
            };

            match report::fetch_and_write_report(&cfg, &workspace_dir, ce_task_id.as_deref()) {
                Ok(full_report) => {
                    if has_flag(&args, "--json") {
                        println!(
                            "GOTI_REPORT_JSON:{}",
                            serde_json::to_string(&full_report).unwrap_or_default()
                        );
                    } else {
                        println!(
                            "[scanforge] Quality Gate: {} | Bugs: {} | Vulnerabilities: {} | Code Smells: {} | Hotspots: {}",
                            full_report.quality_gate,
                            full_report.bugs,
                            full_report.vulnerabilities,
                            full_report.code_smells,
                            full_report.security_hotspots
                        );
                    }

                    // Auto-post to existing PR's Checks section if a PR is already open for this branch
                    match git_ops::sync_existing_pr_checks(&cfg, &workspace_dir, &full_report) {
                        Ok(Some(pr_res)) => {
                            if has_flag(&args, "--json") {
                                println!(
                                    "NIDOQUBE_PR_JSON:{}",
                                    serde_json::to_string(&pr_res).unwrap_or_default()
                                );
                            }
                        }
                        Ok(None) => {}
                        Err(e) => {
                            println!("[scanforge] Auto PR Checks sync warning: {}", e);
                        }
                    }
                }
                Err(e) => {
                    eprintln!("[scanforge] Report fetch warning: {}", e);
                    process::exit(1);
                }
            }
        }
        "commit" => {
            let msg = get_arg(&args, "--message");
            let push = has_flag(&args, "--push");
            let fetched_report = report::fetch_and_write_report(&cfg, &workspace_dir, None).ok();
            match git_ops::commit_with_report(
                &cfg,
                &workspace_dir,
                msg.as_deref(),
                fetched_report.as_ref(),
                push,
            ) {
                Ok(out) => {
                    println!("[scanforge] {}", out);
                }
                Err(e) => {
                    eprintln!("[scanforge] Commit error: {}", e);
                    process::exit(1);
                }
            }
        }
        "pr" => {
            let base = get_arg(&args, "--base").unwrap_or_else(|| "master".to_string());
            let title = get_arg(&args, "--title");
            let description = get_arg(&args, "--description");
            let post_conversation = !has_flag(&args, "--no-conversation");
            let create_branch = has_flag(&args, "--create-branch");
            let branch_type = get_arg(&args, "--branch-type").unwrap_or_else(|| "fix".to_string());
            let ticket = get_arg(&args, "--ticket").unwrap_or_default();
            let branch_slug = get_arg(&args, "--branch-slug").unwrap_or_default();
            let new_branch = if create_branch {
                Some((branch_type.as_str(), ticket.as_str(), branch_slug.as_str()))
            } else {
                None
            };

            let fetched_report = report::fetch_and_write_report(&cfg, &workspace_dir, None).ok();
            match git_ops::raise_or_update_pr_checks(
                &cfg,
                &workspace_dir,
                &base,
                title.as_deref(),
                description.as_deref(),
                post_conversation,
                new_branch,
                fetched_report.as_ref(),
            ) {
                Ok(pr_res) => {
                    if has_flag(&args, "--json") {
                        println!(
                            "NIDOQUBE_PR_JSON:{}",
                            serde_json::to_string(&pr_res).unwrap_or_default()
                        );
                    } else {
                        println!(
                            "[scanforge] PR #{}: {} | Checks: {}",
                            pr_res.pr_number, pr_res.pr_url, pr_res.checks_url
                        );
                    }
                }
                Err(e) => {
                    eprintln!("[scanforge] PR error: {}", e);
                    process::exit(1);
                }
            }
        }
        "comment" => {
            let pr_num = get_arg(&args, "--pr").and_then(|s| s.trim().parse::<u64>().ok());
            let fetched_report = if !cfg.project_key.trim().is_empty() && !cfg.sonar_token.trim().is_empty() {
                report::fetch_and_write_report(&cfg, &workspace_dir, None).ok()
            } else {
                None
            };
            match git_ops::publish_report_to_pr_conversation(
                &cfg,
                &workspace_dir,
                pr_num,
                fetched_report.as_ref(),
            ) {
                Ok(res) => {
                    if has_flag(&args, "--json") {
                        println!(
                            "NIDOQUBE_COMMENT_JSON:{}",
                            serde_json::to_string(&res).unwrap_or_default()
                        );
                    } else {
                        println!(
                            "[scanforge] Published report to PR #{} Conversation: {}",
                            res.pr_number, res.comment_url
                        );
                    }
                }
                Err(e) => {
                    eprintln!("[scanforge] Conversation publish error: {}", e);
                    process::exit(1);
                }
            }
        }
        "config" => {
            if let Some(s) = get_arg(&args, "--sudo-val") {
                cfg.use_sudo = s == "true";
            }
            if has_flag(&args, "--show") {
                println!("{}", serde_json::to_string_pretty(&cfg).unwrap_or_default());
            } else {
                match save_config(&cfg) {
                    Ok(p) => println!("Saved config to {}", p.display()),
                    Err(e) => {
                        eprintln!("Error saving config: {}", e);
                        process::exit(1);
                    }
                }
            }
        }
        _ => {
            print_help();
            process::exit(1);
        }
    }
}
