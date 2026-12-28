//! Step 6 of the start: the package proxy and the container runtime beside the engine.

use crate::direct::*;

/// Starts the package proxy: what the engine's environment gets of it, and the cargo config it gave the run.
pub async fn start_proxy(
    Session { app, req, .. }: Session<'_>,
    deps: &Deps,
    home: &Path,
    owner: Option<(u32, u32)>,
    st: &mut State,
) -> Result<(BTreeMap<String, String>, Option<String>), String> {
    // 6. the package proxy, when the run carries a token and the stage names its index
    let mut proxy_env = BTreeMap::new();
    // The cargo config the proxy gave the run, for the modules that run cargo themselves (the report steps).
    let mut cargo_config_text: Option<String> = None;
    if let (Some(token), Some(ix)) = (&req.packages_token, &app.cfg.packages) {
        let launcher = deps.proxy.clone();
        let proxy_start = ProxyStart {
            host: crate::packages::repository_host(ix, &req.region),
            repository: ix.repository.clone(),
            token: token.clone(),
            expires_at: req.packages_token_expires_at,
            goproxy: app.cfg.goproxy.clone(),
            log: app.log.clone(),
        };
        // Its own task: a start that panics ends as "no packages", the same as one that returns an error.
        let started = tokio::spawn(async move { launcher.start(proxy_start).await })
            .await
            .unwrap_or_else(|_| Err("package proxy: start failed unexpectedly".to_string()));
        match started {
            Ok(p) => {
                proxy_env = p.env();
                let m2 = home.join(".m2");
                mkdirs(&[&m2])?;
                let settings = m2.join("settings.xml");
                std::fs::write(&settings, p.maven_settings_xml())
                    .map_err(named("maven settings"))?;
                // Maven reads `${user.home}/.m2/settings.xml`, and Java's user.home is the password database's (`/home/agent`), not
                // `$HOME` (this run's data directory): the file above would be ignored, and builds would reach for Maven Central. Maven
                // 3.9 reads its arguments from MAVEN_ARGS, so the engine's Maven (and the one the wrapper downloads) names the file.
                proxy_env.insert(
                    "MAVEN_ARGS".to_string(),
                    format!("--settings {}", settings.display()),
                );
                // Cargo: the proxy's `config.toml` in a cargo home of the engine's home replaces crates.io by the proxy's registry. A write
                // that fails is logged and the run goes on: the other tools still reach their sources.
                let cargo_text = p.cargo_config_toml();
                match cargo::place_config(&cargo::home_dir(home), &cargo_text, owner) {
                    Ok(vars) => proxy_env.extend(vars),
                    Err(e) => app
                        .log
                        .line(&format!("direct turn cargo config not placed: {e}")),
                }
                cargo_config_text = Some(cargo_text);
                st.proxy = Some(p);
            }
            // The run goes on without packages; the engine's installs fail where it sees them.
            Err(e) => app
                .log
                .line(&format!("direct turn packages not available: {e}")),
        }
    } else {
        app.log
            .line("direct turn package proxy not started: no token or no index");
    }
    Ok((proxy_env, cargo_config_text))
}

/// Starts the container runtime: what the engine's environment gets of it, and the pids of its long-lived processes.
pub async fn start_containers(
    app: &App,
    deps: &Deps,
    st: &mut State,
) -> (BTreeMap<String, String>, Vec<u32>) {
    // 6b. the container runtime, for an engine user other than root: `ham-containers up` launches the session's rootless runtime
    // in the background and the engine's tests reach it through four variables. A runtime that is missing or fails to start is
    // logged and the run goes on without it; the engine then finds no Docker, as before.
    let mut containers_env = BTreeMap::new();
    let mut runtime_pids: Vec<u32> = Vec::new();
    match app.cfg.engine_user.as_deref() {
        Some(user) if !user.is_empty() && user != "root" => {
            let launcher = deps.containers.clone();
            let containers_start = ContainersStart {
                user: user.to_string(),
                log: app.log.clone(),
            };
            // Its own task: a start that panics ends as "not available", the same as one that returns an error.
            let started = tokio::spawn(async move { launcher.start(containers_start).await })
                .await
                .unwrap_or_else(|_| Err("start failed unexpectedly".to_string()));
            match started {
                Ok(c) => {
                    containers_env = c.env();
                    runtime_pids = c.processes();
                    st.containers = Some(c);
                }
                Err(e) => app
                    .log
                    .line(&format!("direct turn containers not available: {e}")),
            }
        }
        _ => app
            .log
            .line("direct turn containers not started: no engine user"),
    }
    (containers_env, runtime_pids)
}
