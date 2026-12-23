//! SonarQube server lifecycle, auto-setup, and scanner execution.
//!
//! Handles health checks (`/api/system/status`), local Docker provisioning for
//! `sonarqube:community`, automatic project creation and token generation, and
//! running `sonar-scanner-npm` / `sonar-scanner` / `npx @sonar/scan` with an
//! isolated user-owned working directory.

use crate::config::{save_config, GotiConfig};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

/// Health snapshot returned by `nidoqube status`.
#[derive(Debug, Serialize, Deserialize)]
pub struct ServerStatus {
    pub reachable: bool,
    pub status: String,
    pub version: String,
    pub url: String,
}

#[derive(Debug, Deserialize)]
struct SonarSystemStatus {
    status: Option<String>,
    version: Option<String>,
}

/// Helper to execute curl and return (http_code, body).
pub fn http_request(
    method: &str,
    url: &str,
    basic_auth: Option<(&str, &str)>,
    bearer_token: Option<&str>,
    form_fields: &[(&str, &str)],
) -> Result<(u16, String), String> {
    let mut cmd = Command::new("curl");
    cmd.args(["-sS", "--max-time", "15", "-X", method, "-w", "\n%{http_code}"]);

    if let Some((user, pass)) = basic_auth {
        cmd.args(["-u", &format!("{}:{}", user, pass)]);
    } else if let Some(token) = bearer_token {
        cmd.args(["-u", &format!("{}:", token)]);
    }

    for (k, v) in form_fields {
        cmd.args(["--data-urlencode", &format!("{}={}", k, v)]);
    }

    cmd.arg(url);

    let output = cmd
        .output()
        .map_err(|e| format!("Failed to execute curl: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("HTTP request failed: {}", stderr.trim()));
    }

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let (body, code_str) = match stdout.rsplit_once('\n') {
        Some((b, c)) => (b.to_string(), c.trim()),
        None => (String::new(), stdout.trim()),
    };

    let code = code_str.parse::<u16>().unwrap_or(0);
    Ok((code, body))
}

/// Queries `{sonar_url}/api/system/status` to determine whether SonarQube is UP.
pub fn check_server_status(sonar_url: &str) -> ServerStatus {
    let base = sonar_url.trim_end_matches('/');
    let url = format!("{}/api/system/status", base);

    match http_request("GET", &url, None, None, &[]) {
        Ok((200, body)) => {
            if let Ok(parsed) = serde_json::from_str::<SonarSystemStatus>(&body) {
                let st = parsed.status.unwrap_or_else(|| "UNKNOWN".to_string());
                return ServerStatus {
                    reachable: st == "UP",
                    status: st,
                    version: parsed.version.unwrap_or_default(),
                    url: base.to_string(),
                };
            }
            ServerStatus {
                reachable: false,
                status: "INVALID_RESPONSE".to_string(),
                version: String::new(),
                url: base.to_string(),
            }
        }
        _ => ServerStatus {
            reachable: false,
            status: "OFFLINE".to_string(),
            version: String::new(),
            url: base.to_string(),
        },
    }
}

/// Automatically start or provision local SonarQube via Docker if offline,
/// create the project, and generate a SonarQube token automatically.
pub fn auto_setup(cfg: &mut GotiConfig, project_key: &str) -> Result<String, String> {
    if project_key.trim().is_empty() {
        return Err("Project name / key is required for setup.".to_string());
    }
    cfg.project_key = sanitize_project_key(project_key);
    let base = cfg.sonar_url.trim_end_matches('/').to_string();

    println!("[scanforge] Checking SonarQube server at {}...", base);
    let mut st = check_server_status(&base);

    if !st.reachable {
        if base.contains("localhost") || base.contains("127.0.0.1") {
            println!("[scanforge] Local SonarQube is offline. Attempting Docker auto-setup...");
            start_local_sonarqube_docker(&base)?;
            println!("[scanforge] Waiting for SonarQube to become UP (this may take 30-90s on first boot)...");
            let mut ready = false;
            for attempt in 1..=60 {
                st = check_server_status(&base);
                if st.reachable {
                    println!("[scanforge] SonarQube is UP! (version: {})", st.version);
                    ready = true;
                    break;
                }
                if attempt % 5 == 0 {
                    println!(
                        "[scanforge] Still starting... status={} ({}/60)",
                        st.status, attempt
                    );
                }
                thread::sleep(Duration::from_secs(3));
            }
            if !ready {
                return Err(
                    "Timed out waiting for local SonarQube to start. Check `docker logs goti-sonarqube`."
                        .to_string(),
                );
            }
        } else {
            return Err(format!(
                "SonarQube server at {} is not reachable. Verify the URL or start the server.",
                base
            ));
        }
    } else {
        println!(
            "[scanforge] SonarQube is already UP at {} (version: {})",
            base, st.version
        );
    }

    // Try ensuring default password change if needed (SonarQube 9+/10+/25+ forces admin password change on first login)
    let (auth_user, auth_pass) = ensure_admin_credentials(cfg, &base);

    // Create project (ignore error if it already exists)
    println!(
        "[scanforge] Ensuring project '{}' exists in SonarQube...",
        cfg.project_key
    );
    let create_url = format!("{}/api/projects/create", base);
    let _ = http_request(
        "POST",
        &create_url,
        Some((&auth_user, &auth_pass)),
        None,
        &[("name", &cfg.project_key), ("project", &cfg.project_key)],
    );

    // Auto-generate token if not already present or always generate fresh goti token
    println!("[scanforge] Auto-generating SonarQube token...");
    let token_name = format!(
        "goti-scanner-{}-{}",
        cfg.project_key,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    );

    let gen_url = format!("{}/api/user_tokens/generate", base);
    let (code, body) = http_request(
        "POST",
        &gen_url,
        Some((&auth_user, &auth_pass)),
        None,
        &[
            ("name", &token_name),
            ("type", "PROJECT_ANALYSIS_TOKEN"),
            ("projectKey", &cfg.project_key),
        ],
    )?;

    let token = if code == 200 {
        extract_token_from_json(&body)
    } else {
        // Fallback to USER_TOKEN (for older SonarQube versions or if project token fails)
        let (code2, body2) = http_request(
            "POST",
            &gen_url,
            Some((&auth_user, &auth_pass)),
            None,
            &[("name", &token_name)],
        )?;
        if code2 == 200 {
            extract_token_from_json(&body2)
        } else {
            return Err(format!(
                "Could not auto-generate token (HTTP {}): {}. If you changed the SonarQube admin password, update it in Goti Scanner settings or paste an existing token.",
                code2, body2
            ));
        }
    }?;

    cfg.sonar_token = token.clone();
    let saved = save_config(cfg)?;
    println!(
        "[scanforge] Setup complete! Token auto-generated and saved to {}",
        saved.display()
    );

    Ok(token)
}

fn ensure_admin_credentials(cfg: &mut GotiConfig, base: &str) -> (String, String) {
    let user = if cfg.sonar_admin_user.is_empty() {
        "admin".to_string()
    } else {
        cfg.sonar_admin_user.clone()
    };
    let pass = if cfg.sonar_admin_password.is_empty() {
        "admin".to_string()
    } else {
        cfg.sonar_admin_password.clone()
    };

    // Test if current password works on /api/authentication/validate
    let validate_url = format!("{}/api/authentication/validate", base);
    if let Ok((200, body)) = http_request("GET", &validate_url, Some((&user, &pass)), None, &[]) {
        if body.contains("\"valid\":true") {
            // If it's still default "admin", try changing it to "GotiAdmin@1234" if SonarQube requires change
            if pass == "admin" {
                let new_pass = "GotiAdmin@1234";
                let change_url = format!("{}/api/users/change_password", base);
                if let Ok((204, _)) = http_request(
                    "POST",
                    &change_url,
                    Some((&user, &pass)),
                    None,
                    &[
                        ("login", &user),
                        ("previousPassword", &pass),
                        ("password", new_pass),
                    ],
                ) {
                    println!("[scanforge] Updated default SonarQube admin password automatically.");
                    cfg.sonar_admin_password = new_pass.to_string();
                    return (user, new_pass.to_string());
                }
            }
            return (user, pass);
        }
    }

    // Try our auto-configured password in case it was already changed earlier
    let fallback_pass = "GotiAdmin@1234";
    if let Ok((200, body)) = http_request(
        "GET",
        &validate_url,
        Some((&user, fallback_pass)),
        None,
        &[],
    ) {
        if body.contains("\"valid\":true") {
            cfg.sonar_admin_password = fallback_pass.to_string();
            return (user, fallback_pass.to_string());
        }
    }

    (user, pass)
}

fn extract_token_from_json(body: &str) -> Result<String, String> {
    let v: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("Invalid JSON from token API: {}", e))?;
    v.get("token")
        .and_then(|t| t.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| format!("Token field missing in response: {}", body))
}

fn start_local_sonarqube_docker(base: &str) -> Result<(), String> {
    // Check docker availability
    let docker_check = Command::new("docker").arg("--version").output();
    if docker_check.is_err() || !docker_check.unwrap().status.success() {
        return Err(
            "Docker is not installed or not running. Install Docker or start SonarQube manually at http://localhost:9000."
                .to_string(),
        );
    }

    // Extract port from URL (default 9000)
    let port = base
        .rsplit_once(':')
        .and_then(|(_, p)| p.split('/').next())
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(9000);

    // Check if container "goti-sonarqube" already exists
    let inspect = Command::new("docker")
        .args(["ps", "-a", "--filter", "name=^/goti-sonarqube$", "--format", "{{.Names}}"])
        .output()
        .map_err(|e| format!("Failed to query docker: {}", e))?;

    let existing = String::from_utf8_lossy(&inspect.stdout).trim().to_string();
    if existing == "goti-sonarqube" {
        println!("[scanforge] Starting existing Docker container 'goti-sonarqube'...");
        let start = Command::new("docker")
            .args(["start", "goti-sonarqube"])
            .output()
            .map_err(|e| format!("Failed to start goti-sonarqube: {}", e))?;
        if !start.status.success() {
            return Err(format!(
                "docker start failed: {}",
                String::from_utf8_lossy(&start.stderr)
            ));
        }
        return Ok(());
    }

    println!(
        "[scanforge] Pulling & starting sonarqube:community on port {}...",
        port
    );
    let run = Command::new("docker")
        .args([
            "run",
            "-d",
            "--name",
            "goti-sonarqube",
            "-p",
            &format!("{}:9000", port),
            "sonarqube:community",
        ])
        .output()
        .map_err(|e| format!("Failed to run docker container: {}", e))?;

    if !run.status.success() {
        return Err(format!(
            "Failed to start SonarQube container: {}",
            String::from_utf8_lossy(&run.stderr)
        ));
    }

    Ok(())
}

pub fn sanitize_project_key(name: &str) -> String {
    name.trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' || c == ':' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// Run sonar-scanner-npm (or sonar-scanner / npx @sonar/scan) in `workspace_dir`.
/// Returns optional SonarQube CE task ID from `.scannerwork/report-task.txt`.
pub fn run_scanner(cfg: &GotiConfig, workspace_dir: &Path) -> Result<Option<String>, String> {
    if cfg.project_key.trim().is_empty() {
        return Err("Project key is empty. Provide --project <name>.".to_string());
    }
    if cfg.sonar_token.trim().is_empty() {
        return Err(
            "SonarQube token is empty. Run Auto-Setup first or provide a token.".to_string(),
        );
    }

    let base = cfg.sonar_url.trim_end_matches('/');
    let host_arg = format!("-Dsonar.host.url={}", base);
    let token_arg = format!("-Dsonar.token={}", cfg.sonar_token);
    let key_arg = format!("-Dsonar.projectKey={}", cfg.project_key);

    // Use a user-owned working directory under ~/.scanforge/work/<project>
    // so an old root-owned `.scannerwork` in the repo never causes AccessDeniedException
    // and the project git workspace stays clean.
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| "/tmp".to_string());
    let work_dir = std::path::PathBuf::from(home)
        .join(".scanforge")
        .join("work")
        .join(&cfg.project_key);
    std::fs::create_dir_all(&work_dir)
        .map_err(|e| format!("Failed to create scanner work dir {}: {}", work_dir.display(), e))?;
    let work_dir_arg = format!("-Dsonar.working.directory={}", work_dir.display());

    let (bin, extra_args): (&str, Vec<&str>) = if command_exists("sonar-scanner-npm") {
        ("sonar-scanner-npm", vec![])
    } else if command_exists("sonar-scanner") {
        ("sonar-scanner", vec![])
    } else {
        ("npx", vec!["--yes", "@sonar/scan"])
    };

    println!(
        "[scanforge] Running scan with `{}` on project `{}` -> {}",
        bin, cfg.project_key, base
    );

    let mut cmd = if cfg.use_sudo && cfg!(unix) {
        let mut c = Command::new("sudo");
        c.arg(bin);
        c
    } else {
        Command::new(bin)
    };

    cmd.current_dir(workspace_dir)
        .args(&extra_args)
        .arg(&host_arg)
        .arg(&token_arg)
        .arg(&key_arg)
        .arg(&work_dir_arg)
        .arg("-Dsonar.exclusions=**/node_modules/**,**/dist/**,**/coverage/**,**/target/**,.git/**,goti-scanner/**")
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    let status = cmd
        .status()
        .map_err(|e| format!("Failed to execute `{}`: {}", bin, e))?;

    if !status.success() {
        return Err(format!("SonarQube scanner exited with status: {}", status));
    }

    // Parse `<work_dir>/report-task.txt` for ceTaskId
    let report_task_path = work_dir.join("report-task.txt");
    if let Ok(content) = std::fs::read_to_string(&report_task_path) {
        for line in content.lines() {
            if let Some(id) = line.strip_prefix("ceTaskId=") {
                return Ok(Some(id.trim().to_string()));
            }
        }
    }

    Ok(None)
}

fn command_exists(bin: &str) -> bool {
    Command::new("which")
        .arg(bin)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}
