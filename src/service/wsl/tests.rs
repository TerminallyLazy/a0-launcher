use super::*;
use tokio::io::AsyncReadExt;

#[test]
fn selection_excludes_private_wsl1_and_invalid_overrides() {
    let listing = "\u{feff}NAME STATE VERSION\r\n\
        * docker-desktop Running 2\r\nDocker-Desktop-Data Stopped 2\r\n\
        Ubuntu Stopped 2\r\nDebian Running 2\r\nLegacy Running 1\r\n";
    assert_eq!(select_distro(listing, "", false).as_deref(), Some("Ubuntu"));
    assert_eq!(select_distro(listing, "", true).as_deref(), Some("Debian"));
    assert_eq!(select_distro(listing, "Ubuntu", true), None);
    for name in ["docker-desktop", "Docker-Desktop-Data", "Legacy", "Missing"] {
        assert_eq!(select_distro(listing, name, false), None);
    }
    let utf16: Vec<_> = listing.encode_utf16().flat_map(u16::to_le_bytes).collect();
    assert_eq!(
        select_distro(&decode(&utf16), "Debian", true).as_deref(),
        Some("Debian")
    );
    assert_eq!(
        select_distro(
            "Default Version: 2\nVersione predefinita: 2\nLegacy Running 1",
            "",
            false
        ),
        None
    );
}

#[test]
fn default_then_ubuntu_then_first_eligible_distribution() {
    let listing = "* Research  Lab   Stopped  2\nDebian Running 2\nUbuntu-24.04 running 2";
    assert_eq!(
        select_distro(listing, "", false).as_deref(),
        Some("Research  Lab")
    );
    assert_eq!(
        select_distro(listing, "", true).as_deref(),
        Some("Ubuntu-24.04")
    );
    assert_eq!(
        select_distro(listing, "Debian", false).as_deref(),
        Some("Debian")
    );
    assert_eq!(
        select_distro("Alpine Stopped 2\nDebian Running 2", "", false).as_deref(),
        Some("Alpine")
    );
    assert_eq!(
        select_distro("Ubuntu-22.04 Running 2\nUbuntu Running 2", "", false).as_deref(),
        Some("Ubuntu")
    );
}

#[test]
fn launch_target_and_script_are_separate_arguments() {
    for invalid in [
        "",
        " --help",
        "--system",
        "docker-desktop",
        "Docker-Desktop-Data",
        "bad\nname",
        "bad\u{0}name",
    ] {
        assert!(!valid_distro(invalid));
    }
    let distro = "Team's Ubuntu";
    assert!(valid_distro(distro));
    let cmd = helper(distro, &["sh", "-c", PROBE]);
    assert_eq!(cmd.as_std().get_program(), "wsl.exe");
    let args: Vec<_> = cmd.as_std().get_args().collect();
    assert_eq!(
        args,
        ["-d", distro, "-u", "root", "--exec", "sh", "-c", PROBE]
    );
    assert_eq!(LOOPBACK, SocketAddrV4::new(Ipv4Addr::LOCALHOST, 23750));
}

#[tokio::test]
async fn half_closed_upload_can_still_receive_a_full_binary_response() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let endpoint = listener.local_addr().unwrap();
    let mut client = TcpStream::connect(endpoint).await.unwrap();
    let (socket, _) = listener.accept().await.unwrap();
    let (input, mut upstream) = io::duplex(4096);
    let (mut downstream, output) = io::duplex(4096);
    let data: Vec<u8> = (0u8..=255).cycle().take(143_360).collect();
    let engine = async {
        let mut request = Vec::new();
        upstream.read_to_end(&mut request).await.unwrap();
        assert_eq!(request, data);
        downstream.write_all(&data).await.unwrap();
        downstream.shutdown().await.unwrap();
    };
    let caller = async {
        client.write_all(&data).await.unwrap();
        client.shutdown().await.unwrap();
        let mut response = Vec::new();
        client.read_to_end(&mut response).await.unwrap();
        assert_eq!(response, data);
    };
    let (result, (), ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(transfer(socket, input, output), engine, caller)
    })
    .await
    .unwrap();
    result.unwrap();
}

#[tokio::test]
async fn closing_releases_the_listener_and_held_stdin() {
    // A local read builtin simulates only the keepalive pipe. A connection
    // without input must never launch a WSL or Docker executable.
    #[cfg(windows)]
    let mut child = {
        let mut cmd = command("cmd.exe");
        cmd.args(["/D", "/Q", "/C", "set /p hold="]);
        cmd
    };
    #[cfg(unix)]
    let mut child = {
        let mut cmd = command("sh");
        cmd.args(["-c", "IFS= read -r line || :"]);
        cmd
    };
    let keeper = child
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let endpoint = listener.local_addr().unwrap();
    let mut socket = TcpStream::connect(endpoint).await.unwrap();
    let stop = CancellationToken::new();
    let task = tokio::spawn(serve(listener, "fixture".into(), keeper, stop.clone()));
    tokio::task::yield_now().await;
    assert!(!task.is_finished());
    stop.cancel();
    timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(socket.read(&mut [0u8]).await, Ok(0) | Err(_)));
    assert!(TcpStream::connect(endpoint).await.is_err());
}
