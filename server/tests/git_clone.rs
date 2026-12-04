//! The plugin marketplace cloned by real Git over HTTP, as `claude plugin install` and `codex plugin marketplace add`
//! do. Skipped when Git is not installed.

mod common;

use std::path::Path;
use std::process::Command;

use common::{Env, TestResult};
use relay_hub::app::Hub;

fn git(directory: &Path, home: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new("git")
        .args(args)
        .current_dir(directory)
        // Keep the user's own Git configuration (URL rewrites, credential helpers) out of the test.
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
}

fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

type Checked = Result<(), String>;

fn check(output: &std::process::Output, what: &str) -> Checked {
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "{what} failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn git_clones_the_marketplace_fully_and_shallowly() -> TestResult {
    if !git_available() {
        eprintln!("git is not installed; skipping");
        return Ok(());
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let public = format!("http://127.0.0.1:{port}");
    let env = Env::with_public_url(Some(&public));
    let router = Hub::new(env.settings.clone(), env.store.clone()).router();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(relay_hub::serve(listener, router, async move {
        let _ = stopped.await;
    }));
    let work = tempfile::tempdir()?;
    let root = work.path().to_path_buf();
    let url = format!("{public}/agents.git");
    let expected_head = relay_hub::agents::Repository::build(&relay_hub::agents::plugin_files(&public)).head();
    let result = tokio::task::spawn_blocking(move || -> Checked {
        let text = |error: std::io::Error| error.to_string();
        let home = root.join("home");
        std::fs::create_dir_all(&home).map_err(text)?;
        let clones: [(&str, Vec<&str>); 3] = [
            ("full", vec!["clone", &url, "full"]),
            ("shallow", vec!["clone", "--depth", "1", &url, "shallow"]),
            ("v0", vec!["-c", "protocol.version=0", "clone", &url, "v0"]),
        ];
        for (name, args) in clones {
            check(&git(&root, &home, &args).map_err(text)?, &format!("git clone ({name})"))?;
            let checkout = root.join(name);
            let skill =
                std::fs::read_to_string(checkout.join("plugins/relay-hub/skills/health/SKILL.md")).map_err(text)?;
            assert!(skill.starts_with("---\nname: health\n"));
            let dashboards_skill =
                std::fs::read_to_string(checkout.join("plugins/relay-hub/skills/dashboards/SKILL.md")).map_err(text)?;
            assert!(dashboards_skill.starts_with("---\nname: dashboards\n"));
            let mcp = std::fs::read_to_string(checkout.join("plugins/relay-hub/.mcp.json")).map_err(text)?;
            assert!(mcp.contains(&format!("{public}/mcp")));
            assert!(checkout.join(".claude-plugin/marketplace.json").is_file());
            assert!(checkout.join(".agents/plugins/marketplace.json").is_file());
            assert!(checkout.join("plugins/relay-hub/assets/icon.png").is_file());
            let head = git(&checkout, &home, &["rev-parse", "HEAD"]).map_err(text)?;
            check(&head, "git rev-parse")?;
            assert_eq!(String::from_utf8_lossy(&head.stdout).trim(), expected_head);
            check(&git(&checkout, &home, &["fsck", "--strict"]).map_err(text)?, "git fsck")?;
            // Nothing changed, so a fetch has nothing to do.
            check(&git(&checkout, &home, &["fetch"]).map_err(text)?, "git fetch")?;
            let status = git(&checkout, &home, &["status", "--porcelain"]).map_err(text)?;
            assert!(status.stdout.is_empty());
        }
        let shallow = git(&root.join("shallow"), &home, &["rev-parse", "--is-shallow-repository"]).map_err(text)?;
        assert_eq!(String::from_utf8_lossy(&shallow.stdout).trim(), "true");
        let log = git(&root.join("full"), &home, &["log", "--format=%an <%ae> %at %s"]).map_err(text)?;
        assert_eq!(
            String::from_utf8_lossy(&log.stdout).trim(),
            "Relay Hub <relay-hub@localhost> 1767225600 Relay Hub plugins"
        );
        Ok(())
    })
    .await;
    let _ = stop.send(());
    let _ = server.await;
    result.map_err(|error| error.to_string())??;
    Ok(())
}
