//! Windows-only local Docker bridge. The Linux side connects to a fixed
//! Unix socket. It never listens on the distro's network interfaces.
use super::{Service, command, error, run, windows::decode};
use anyhow::{Context, Result, ensure};
use socket2::SockRef;
use std::{
    env,
    net::{Ipv4Addr, SocketAddrV4},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{self, AsyncRead, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    sync::Mutex,
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

const LOOPBACK: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 23750);
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const PROBE: &str = "command -v dockerd >/dev/null && command -v python3 >/dev/null && test -S /var/run/docker.sock";
const KEEPALIVE: &str = "a0-launcher-wsl-keepalive";

// A separate pipe in each direction preserves Docker uploads, pulls and
// archive downloads without buffering them in memory or decoding text.
const RELAY: &str = r#"
import os, socket, threading
sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
sock.connect('/var/run/docker.sock')
def upload():
    try:
        while True:
            chunk = os.read(0, 65536)
            if not chunk:
                break
            sock.sendall(chunk)
    except OSError:
        pass
    finally:
        try:
            sock.shutdown(socket.SHUT_WR)
        except OSError:
            pass
threading.Thread(target=upload, daemon=True).start()
while True:
    chunk = sock.recv(65536)
    if not chunk:
        break
    pending = memoryview(chunk)
    while pending:
        pending = pending[os.write(1, pending):]
"#;

fn unavailable() -> anyhow::Error {
    error(
        "RUNTIME_START_FAILED",
        "The local WSL Docker bridge is unavailable. Check the selected distribution and Docker Engine.",
    )
}

pub(super) fn valid_distro(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && !name.starts_with('-')
        && !name.contains(['"', ':', '/', '\\', '*'])
        && !name.chars().any(char::is_control)
        && !["docker-desktop", "docker-desktop-data"]
            .iter()
            .any(|private| name.eq_ignore_ascii_case(private))
}

/// Parse the last two columns, preserving spaces in a registered name.
/// An explicit override must match an eligible row, with no implicit default.
pub(super) fn select_distro(listing: &str, preferred: &str, running_only: bool) -> Option<String> {
    let listing = listing.replace('\0', "");
    listing
        .trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let default = line.starts_with('*');
            let row = line.strip_prefix('*').unwrap_or(line).trim();
            let (row, version) = row.rsplit_once(char::is_whitespace)?;
            if version != "2" {
                return None;
            }
            let (name, state) = row.trim_end().rsplit_once(char::is_whitespace)?;
            let name = name.trim_end();
            if !valid_distro(name)
                || state.contains(':')
                || (running_only && !state.eq_ignore_ascii_case("running"))
                || (!preferred.is_empty() && preferred != name)
            {
                return None;
            }
            let rank = if default {
                0
            } else if name.eq_ignore_ascii_case("Ubuntu") {
                1
            } else if name
                .get(..6)
                .is_some_and(|s| s.eq_ignore_ascii_case("Ubuntu"))
            {
                2
            } else {
                3
            };
            Some((rank, name))
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, name)| name.to_owned())
}

fn helper(distro: &str, args: &[&str]) -> Command {
    let mut cmd = command("wsl.exe");
    cmd.args(["-d", distro, "-u", "root", "--exec"]).args(args);
    cmd
}

async fn preflight(preferred: &str, running_only: bool) -> Result<String> {
    let list = run(
        command("wsl.exe").args(["-l", "-v"]),
        PROBE_TIMEOUT,
        64 * 1024,
    )
    .await?;
    ensure!(list.status.success(), unavailable());
    let distro =
        select_distro(&decode(&list.stdout), preferred, running_only).ok_or_else(unavailable)?;
    let mut cmd = helper(&distro, &["sh", "-c", PROBE]);
    ensure!(
        run(&mut cmd, PROBE_TIMEOUT, 4096).await?.status.success(),
        unavailable()
    );
    Ok(distro)
}

// Retain the WSL session by holding a pipe open. EOF releases the single
// shell builtin on shutdown, even if the host crashes. No sleep descendant
// or global process-name cleanup can affect another Launcher's session.
fn keepalive(distro: &str) -> io::Result<Child> {
    helper(distro, &["sh", "-c", "IFS= read -r line || :", KEEPALIVE])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

async fn transfer(
    socket: TcpStream,
    mut input: impl AsyncWrite + Unpin,
    mut output: impl AsyncRead + Unpin,
) -> io::Result<()> {
    let (mut reader, mut writer) = socket.into_split();
    let upload = async move {
        io::copy(&mut reader, &mut input).await?;
        // Close the pipe itself. AsyncWrite::shutdown alone may leave the
        // Windows handle open and prevent Python from seeing a half-close.
        drop(input);
        io::Result::Ok(())
    };
    let download = async {
        io::copy(&mut output, &mut writer).await?;
        writer.shutdown().await
    };
    tokio::pin!(download);
    tokio::select! {
        result=upload => {
            result?;
            download.await
        },
        result=&mut download => result,
    }
}

async fn relay(socket: TcpStream, distro: String) -> Result<()> {
    let _ = SockRef::from(&socket).set_keepalive(true);
    // A bare TCP health check must not consume a Linux process.
    if !matches!(
        timeout(PROBE_TIMEOUT, socket.peek(&mut [0u8])).await,
        Ok(Ok(1))
    ) {
        return Ok(());
    }
    let mut child = helper(&distro, &["python3", "-I", "-u", "-c", RELAY])
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let input = child.stdin.take().context("No bridge input")?;
    let output = child.stdout.take().context("No bridge output")?;
    transfer(socket, input, output).await?;
    // A stuck or disconnected relay is terminated on drop.
    let _ = timeout(Duration::from_millis(500), child.wait()).await;
    Ok(())
}

async fn serve(listener: TcpListener, distro: String, mut keeper: Child, stop: CancellationToken) {
    // Child::wait closes stdin unless it was explicitly taken.
    let hold = keeper.stdin.take();
    let mut relays = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _=stop.cancelled()=>break,
            _=keeper.wait()=>break,
            _=relays.join_next(), if !relays.is_empty()=>{},
            connection=listener.accept(), if relays.len()<64=>{
                match connection {
                    Ok((socket,peer)) if peer.ip().is_loopback()=>{
                        relays.spawn(relay(socket,distro.clone()));
                    }
                    Ok(_)=>{},
                    Err(e) if matches!(e.kind(), io::ErrorKind::Interrupted|io::ErrorKind::ConnectionAborted)=>{},
                    Err(_)=>break,
                }
            }
        }
    }
    drop(listener);
    drop(hold);
    relays.shutdown().await;
    let _ = timeout(Duration::from_millis(500), keeper.wait()).await;
}

struct Bridge {
    distro: String,
    stop: CancellationToken,
    task: JoinHandle<()>,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

#[derive(Default)]
pub(super) struct Wsl {
    active: Mutex<Option<Bridge>>,
}

impl Wsl {
    async fn start(
        &self,
        preferred: &str,
        running_only: bool,
        closing: &CancellationToken,
    ) -> Result<()> {
        // Serialize automatic discovery and explicit setup. Never reroute a
        // live endpoint to a different distro under in-flight operations.
        let mut active = self.active.lock().await;
        if let Some(bridge) = active.as_ref().filter(|b| !b.task.is_finished()) {
            ensure!(
                preferred.is_empty() || bridge.distro == preferred,
                error(
                    "RUNTIME_START_FAILED",
                    "A different WSL distribution is in use. Reopen Launcher before switching."
                )
            );
            return Ok(());
        }
        let distro = preflight(preferred, running_only)
            .await
            .map_err(|_| unavailable())?;
        let listener = TcpListener::bind(LOOPBACK)
            .await
            .map_err(|e| match e.kind() {
                io::ErrorKind::AddrInUse => error(
                    "RUNTIME_START_FAILED",
                    "Another process is using the local Docker bridge port 23750.",
                ),
                _ => unavailable(),
            })?;
        let keeper = keepalive(&distro).map_err(|_| unavailable())?;
        let stop = closing.child_token();
        let task = tokio::spawn(serve(listener, distro.clone(), keeper, stop.clone()));
        *active = Some(Bridge { distro, stop, task });
        Ok(())
    }

    pub(super) async fn shutdown(&self) {
        let active = self.active.lock().await.take();
        if let Some(mut bridge) = active {
            bridge.stop.cancel();
            if timeout(Duration::from_secs(1), &mut bridge.task)
                .await
                .is_err()
            {
                bridge.task.abort();
            }
        }
    }
}

impl Service {
    pub(super) async fn prepare_wsl_proxy(&self, running_only: bool) -> Result<()> {
        let preferred = env::var_os("A0_WSL_DOCKER_DISTRO").unwrap_or_default();
        self.open_wsl_proxy(
            preferred.to_str().ok_or_else(unavailable)?.trim(),
            running_only,
        )
        .await
    }

    pub(super) async fn ensure_wsl_proxy(&self, distro: &str) -> Result<()> {
        ensure!(valid_distro(distro), unavailable());
        self.open_wsl_proxy(distro, false).await
    }

    async fn open_wsl_proxy(&self, preferred: &str, running_only: bool) -> Result<()> {
        ensure!(!self.smoke, unavailable());
        tokio::select! {
            biased;
            _=self.closing.cancelled()=>Err(unavailable()),
            result=self.wsl.start(preferred,running_only,&self.closing)=>result,
        }
    }
}

#[cfg(test)]
mod tests;
