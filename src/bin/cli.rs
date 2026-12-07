use oxide_launcher::*;
use std::path::PathBuf;
use std::sync::Arc;

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let dir = PathBuf::from(flag(&a, "--dir").unwrap_or_else(|| "./minecraft".into()));
    match a.first().map(String::as_str) {
        Some("list") => {
            let m = fetch_manifest(&http_client()?).await?;
            println!("latest release: {}  snapshot: {}", m.latest.release, m.latest.snapshot);
            for v in m.versions.iter().filter(|v| v.kind == "release").take(40) {
                println!("{}", v.id);
            }
        }
        Some(cmd @ ("install" | "launch")) => {
            let ver = a.get(1).cloned().unwrap_or_else(|| "latest".into());
            let prog = Arc::new(Progress::default());
            let p2 = prog.clone();
            let ticker = tokio::spawn(async move {
                loop {
                    let (d, t) = p2.snapshot();
                    eprint!("\rdownloading {d}/{t}   ");
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                }
            });
            let mut opts = InstallOptions::default();
            if let Some(c) = flag(&a, "--jobs").and_then(|c| c.parse().ok()) { opts.concurrency = c; }
            opts.verify_sha1 = a.iter().any(|x| x == "--verify");
            let id = install(&dir, &ver, &opts, prog.clone()).await?;
            ticker.abort();
            let (d, t) = prog.snapshot();
            eprintln!("\rdownloading {d}/{t}   done.");
            if cmd == "launch" {
                let o = LaunchOptions {
                    username: flag(&a, "--user").unwrap_or_else(|| "Player".into()),
                    java: flag(&a, "--java").unwrap_or_else(|| "java".into()),
                    max_ram_mb: flag(&a, "--ram").and_then(|r| r.parse().ok()).unwrap_or(2048),
                    ..Default::default()
                };
                let spec = build_launch(&dir, &id, &o)?;
                spawn(&spec)?.wait()?;
            }
        }
        _ => eprintln!("usage:\n  oxide list\n  oxide install <version|latest> [--dir D] [--jobs N] [--verify]\n  oxide launch  <version|latest> [--dir D] [--user NAME] [--ram MB] [--java PATH]"),
    }
    Ok(())
}
