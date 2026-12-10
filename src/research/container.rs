use crate::config::Config;
use std::{process::Stdio, time::Duration};
use tokio::{
    process::Command,
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{Instant, sleep_until, timeout},
};

#[derive(Clone, Default)]
pub struct Container {
    commands: Option<mpsc::UnboundedSender<CommandMessage>>,
}

enum CommandMessage {
    Acquire(oneshot::Sender<()>),
    Release,
    Shutdown,
}

pub struct Lease(mpsc::UnboundedSender<CommandMessage>);

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.0.send(CommandMessage::Release);
    }
}

impl Container {
    pub fn start(config: &Config) -> (Self, Option<JoinHandle<()>>) {
        let settings = &config.web_search;
        let name = settings.searxng.podman_container.clone();
        let endpoint = super::http_url(super::provider(config)).ok();
        let (Some(name), Some(mut endpoint)) = (name, endpoint) else {
            return (Self::default(), None);
        };
        if !settings.enabled
            || !matches!(
                endpoint.host_str(),
                Some("127.0.0.1" | "localhost" | "[::1]")
            )
        {
            return (Self::default(), None);
        }
        endpoint.set_path("/");
        endpoint.set_query(None);
        endpoint.set_fragment(None);
        let (commands, receiver) = mpsc::unbounded_channel();
        let worker = tokio::spawn(supervise(name, endpoint, receiver));
        (
            Self {
                commands: Some(commands),
            },
            Some(worker),
        )
    }

    pub async fn acquire(&self) -> Option<Lease> {
        let commands = self.commands.as_ref()?;
        let (ready, wait) = oneshot::channel();
        commands.send(CommandMessage::Acquire(ready)).ok()?;
        let lease = Lease(commands.clone());
        let _ = wait.await;
        Some(lease)
    }

    pub async fn shutdown(self, worker: Option<JoinHandle<()>>) {
        if let (Some(commands), Some(worker)) = (self.commands, worker) {
            let _ = commands.send(CommandMessage::Shutdown);
            let _ = worker.await;
        }
    }
}

async fn supervise(
    name: String,
    endpoint: reqwest::Url,
    mut commands: mpsc::UnboundedReceiver<CommandMessage>,
) {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(400))
        .build()
    else {
        return;
    };
    let mut clients = 0usize;
    let mut started = false;
    let mut stop_at = None;
    let mut last_probe: Option<Instant> = None;
    loop {
        let next = if let Some(at) = stop_at {
            tokio::select! {
                biased;
                command = commands.recv() => command,
                _ = sleep_until(at) => {
                    stop_at = None;
                    started = !stop(&name).await;
                    last_probe = None;
                    continue;
                }
            }
        } else {
            commands.recv().await
        };
        match next {
            Some(CommandMessage::Acquire(ready)) => {
                if last_probe.is_none_or(|last| last.elapsed() >= Duration::from_secs(2)) {
                    if (!started || !http_ready(&client, &endpoint).await)
                        && podman(&["start", "--", &name]).await
                    {
                        started = true;
                        wait_for_http(&client, &endpoint).await;
                    }
                    last_probe = Some(Instant::now());
                }
                clients += 1;
                stop_at = None;
                let _ = ready.send(());
            }
            Some(CommandMessage::Release) => {
                clients = clients.saturating_sub(1);
                if clients == 0 && started {
                    stop_at = Some(Instant::now() + Duration::from_secs(3));
                }
            }
            Some(CommandMessage::Shutdown) | None => break,
        }
    }
    if started {
        stop(&name).await;
    }
}

async fn stop(name: &str) -> bool {
    let args = ["stop", "--time", "10", "--", name];
    podman(&args).await || podman(&args).await
}

async fn http_ready(client: &reqwest::Client, endpoint: &reqwest::Url) -> bool {
    client.get(endpoint.clone()).send().await.is_ok()
}

async fn wait_for_http(client: &reqwest::Client, endpoint: &reqwest::Url) {
    // Podman can expose the TCP port before the SearXNG worker can serve HTTP.
    if timeout(Duration::from_secs(7), async {
        while !http_ready(client, endpoint).await {
            tokio::time::sleep(Duration::from_millis(180)).await;
        }
    })
    .await
    .is_err()
    {
        eprintln!("SearXNG did not become ready over HTTP after container startup");
    }
}

async fn podman(args: &[&str]) -> bool {
    let result = timeout(
        Duration::from_secs(18),
        Command::new("podman")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await;
    match result {
        Ok(Ok(output)) if output.status.success() => true,
        Ok(Ok(output)) => {
            eprintln!(
                "SearXNG podman {} failed: {}",
                args[0],
                String::from_utf8_lossy(&output.stderr).trim()
            );
            false
        }
        Ok(Err(error)) => {
            eprintln!("SearXNG podman {} failed: {error}", args[0]);
            false
        }
        Err(_) => {
            eprintln!("SearXNG podman {} timed out", args[0]);
            false
        }
    }
}
