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
        let (Some(name), Some(endpoint)) = (name, endpoint) else {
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
        let host = endpoint
            .host_str()
            .unwrap_or_default()
            .trim_matches(['[', ']'])
            .to_owned();
        let port = endpoint.port_or_known_default().unwrap_or(8888);
        let (commands, receiver) = mpsc::unbounded_channel();
        let worker = tokio::spawn(supervise(name, host, port, receiver));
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
    host: String,
    port: u16,
    mut commands: mpsc::UnboundedReceiver<CommandMessage>,
) {
    let mut clients = 0usize;
    let mut started = false;
    let mut stop_at = None;
    loop {
        let next = if let Some(at) = stop_at {
            tokio::select! {
                biased;
                command = commands.recv() => command,
                _ = sleep_until(at) => {
                    stop_at = None;
                    started = !stop(&name).await;
                    continue;
                }
            }
        } else {
            commands.recv().await
        };
        match next {
            Some(CommandMessage::Acquire(ready)) => {
                if clients == 0 && !started {
                    started = podman(&["start", "--", &name]).await;
                    if started {
                        wait_for_listener(&host, port).await;
                    }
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

async fn wait_for_listener(host: &str, port: u16) {
    let _ = timeout(Duration::from_secs(3), async {
        while tokio::net::TcpStream::connect((host, port)).await.is_err() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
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
