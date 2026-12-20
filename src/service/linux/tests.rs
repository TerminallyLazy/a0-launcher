use super::super::code;
use super::*;
use std::cell::{Cell, RefCell};

const DESKTOP: &str = "/home/demo/.docker/desktop/docker.sock";

struct Fake {
    binaries: Vec<&'static str>,
    root: bool,
    user: &'static str,
    groups: &'static str,
    sudo: bool,
    desktop_service: bool,
    desktop_dir: bool,
    native: Cell<Socket>,
    status: i32,
    launched: RefCell<Vec<String>>,
    phases: RefCell<Vec<String>>,
}

fn runtime(binaries: Vec<&'static str>) -> Runtime<Fake> {
    Runtime(Fake {
        binaries,
        root: false,
        user: "demo",
        groups: "demo",
        sudo: false,
        desktop_service: false,
        desktop_dir: false,
        native: Cell::new(Socket::Unavailable),
        status: 0,
        launched: RefCell::default(),
        phases: RefCell::default(),
    })
}

impl Host for Fake {
    fn is_root(&self) -> bool {
        self.root
    }
    async fn username(&self) -> String {
        self.user.to_owned()
    }
    async fn desktop_installed(&self) -> bool {
        self.desktop_dir
    }
    fn desktop_socket(&self) -> Result<String> {
        Ok(DESKTOP.into())
    }
    async fn probe(&self, path: &str) -> Socket {
        match path {
            ENGINE => self.native.get(),
            DESKTOP => Socket::Ready,
            _ => panic!("unexpected socket"),
        }
    }

    async fn check(&self, program: &str, args: &[&str]) -> Option<String> {
        match (program, args) {
            ("/bin/sh", ["-c", r#"command -v "$1""#, "sh", name]) => self
                .binaries
                .contains(name)
                .then(|| format!("/usr/bin/{name}")),
            ("id", ["-nG", user]) if *user == self.user => Some(self.groups.to_owned()),
            (
                "systemctl",
                [
                    "--user",
                    "show",
                    "docker-desktop.service",
                    "--property=LoadState",
                    "--value",
                ],
            ) => self.desktop_service.then(|| "loaded".into()),
            ("sudo", ["-n", "true"]) => {
                assert!(!self.binaries.contains(&"pkexec") && !self.root);
                self.sudo.then(String::new)
            }
            _ => panic!("unexpected host probe"),
        }
    }

    async fn launch(
        &self,
        program: &str,
        args: &[&str],
        limit: Duration,
        installing: Option<&dyn Fn()>,
    ) -> Result<Option<i32>> {
        self.launched
            .borrow_mut()
            .push(format!("{program} {}", args.join(" ")));
        if let Some(notify) = installing {
            assert_eq!(limit, INSTALL_TIMEOUT);
            if self.status == 0 {
                notify();
            }
        } else {
            assert_eq!(limit, START_TIMEOUT);
        }
        Ok(Some(self.status))
    }
}

impl Runtime<Fake> {
    async fn execute(&self, assessment: &Value) -> Result<Value> {
        self.provision(assessment, &CancellationToken::new(), &|_, phase| {
            self.0.phases.borrow_mut().push(phase.to_owned());
        })
        .await
    }
}

#[tokio::test]
async fn desktop_reuse_precedes_native_setup_and_targeted_start_ignores_a_ready_engine() {
    let mut machine = runtime(vec!["docker", "apt-get"]);
    machine.0.desktop_service = true;
    let stopped = machine.assess(false).await.unwrap();
    assert_eq!(stopped["mode"], "docker_desktop");
    machine.0.desktop_service = false;
    machine.0.desktop_dir = true;
    machine.0.native.set(Socket::Ready);
    assert_eq!(machine.assess(false).await.unwrap()["state"], "ready");
    assert_eq!(machine.assess(true).await.unwrap(), stopped);
    let started = machine.execute(&stopped).await.unwrap();
    assert_eq!(
        started["endpoint"]["dockerHost"],
        format!("unix://{DESKTOP}")
    );
    assert_eq!(
        *machine.0.launched.borrow(),
        ["systemctl --user start docker-desktop"]
    );
    assert_eq!(
        *machine.0.phases.borrow(),
        ["start_desktop", "wait_desktop"]
    );
}

#[tokio::test]
async fn native_start_does_not_install_and_auth_decline_never_retries_via_sudo() {
    let mut machine = runtime(vec!["dockerd", "apt-get", "pkexec"]);
    machine.0.sudo = true;
    assert!(machine.assess(true).await.unwrap().is_null());
    let stopped = machine.assess(false).await.unwrap();
    assert_eq!(stopped["state"], "engine_stopped");
    machine.0.status = 126;
    assert_eq!(
        code(&machine.execute(&stopped).await.unwrap_err()),
        "RUNTIME_AUTH_DECLINED"
    );
    assert_eq!(
        *machine.0.launched.borrow(),
        [format!("pkexec /bin/sh -c {START}")]
    );
    machine.0.status = 0;
    machine.0.native.set(Socket::Ready);
    assert_eq!(machine.execute(&stopped).await.unwrap(), endpoint(ENGINE));
}

#[tokio::test]
async fn permission_denial_distinguishes_relogin_from_group_repair() {
    let mut machine = runtime(vec!["docker"]);
    machine.0.native.set(Socket::Denied);
    machine.0.groups = "demo docker-users";
    let manual = machine.assess(false).await.unwrap();
    assert_eq!(manual["manualCommand"], "sudo usermod -aG docker 'demo'");
    assert_eq!(manual["manualPackages"], json!([]));
    machine.0.sudo = true;
    let repair = machine.assess(false).await.unwrap();
    assert_eq!(repair["state"], "needs_group_membership");
    assert_eq!(
        code(&machine.execute(&repair).await.unwrap_err()),
        "RUNTIME_NEEDS_RELOGIN"
    );
    let command = machine.0.launched.borrow()[0].clone();
    assert!(command.starts_with("sudo -n /bin/sh -c if getent group docker"));
    assert!(command.contains("usermod -aG docker 'demo'"));
    assert!(!command.contains("systemctl"));
    machine.0.groups = "demo docker";
    assert_eq!(
        machine.assess(false).await.unwrap()["state"],
        "needs_relogin"
    );
}

#[tokio::test]
async fn automatic_managers_install_start_and_repair_access_with_one_authorization() {
    for (binary, manager, install) in [
        (
            "apt-get",
            "apt",
            "apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y docker.io",
        ),
        (
            "dnf",
            "dnf",
            "dnf install -y moby-engine || dnf install -y docker",
        ),
        ("pacman", "pacman", "pacman -Sy --noconfirm docker"),
        (
            "zypper",
            "zypper",
            "zypper --non-interactive install docker",
        ),
    ] {
        let mut machine = runtime(vec!["rpm", binary]);
        let manual = machine.assess(false).await.unwrap();
        assert_eq!(manual["state"], "manual_install");
        assert_eq!(manual["manualPackages"], json!(MANUAL_PACKAGES));
        assert!(text(&manual["manualCommand"]).starts_with(install));
        machine.0.sudo = true;
        machine.0.native.set(Socket::Denied);
        let setup = machine.assess(false).await.unwrap();
        assert_eq!(setup["packageManager"], manager);
        assert_eq!(setup["state"], "not_provisioned");
        assert_eq!(
            code(&machine.execute(&setup).await.unwrap_err()),
            "RUNTIME_NEEDS_RELOGIN"
        );
        let scripts = machine.0.launched.borrow();
        assert_eq!(scripts.len(), 1);
        assert!(scripts[0].starts_with(&format!("sudo -n /bin/sh -c {install} && {START} && ")));
        assert!(scripts[0].contains("usermod -aG docker 'demo'"));
        assert_eq!(
            *machine.0.phases.borrow(),
            [
                "authorization",
                "install_engine",
                "start_engine",
                "check_access"
            ]
        );
    }
}

#[tokio::test]
async fn manual_only_missing_and_untrusted_manager_ids_cannot_launch_commands() {
    for binary in ["rpm", "yast"] {
        let machine = runtime(vec![binary]);
        let setup = machine.assess(false).await.unwrap();
        assert_eq!(setup["state"], "manual_install");
        assert_eq!(setup["packageManager"], binary);
        assert!(setup["manualCommand"].is_null());
    }
    let machine = runtime(vec![]);
    assert_eq!(machine.assess(false).await.unwrap()["state"], "unsupported");
    let setup = json!({"state":"not_provisioned","packageManager":"apt; bogus"});
    assert_eq!(
        code(&machine.execute(&setup).await.unwrap_err()),
        "RUNTIME_UNSUPPORTED"
    );
    assert!(machine.0.launched.borrow().is_empty());
}

#[tokio::test]
async fn cancellation_and_unsafe_accounts_stop_before_launch_and_root_skips_group_changes() {
    let mut machine = runtime(vec!["apt-get", "pkexec"]);
    let setup = machine.assess(false).await.unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let result = machine
        .provision(&setup, &cancel, &|_, _| panic!("unexpected progress"))
        .await;
    assert_eq!(code(&result.unwrap_err()), "OP_CANCELED");
    machine.0.user = "demo' whoami";
    assert_eq!(
        code(&machine.execute(&setup).await.unwrap_err()),
        "INVALID_USERNAME"
    );
    assert!(machine.0.launched.borrow().is_empty());
    machine.0.root = true;
    machine.0.native.set(Socket::Ready);
    assert_eq!(machine.execute(&setup).await.unwrap(), endpoint(ENGINE));
    let calls = machine.0.launched.borrow();
    assert!(calls[0].starts_with("/bin/sh -c apt-get"));
    assert!(!calls[0].contains("usermod"));
}

#[tokio::test]
async fn successful_start_command_is_not_ready_while_exact_engine_probe_fails() {
    let machine = runtime(vec!["docker", "pkexec"]);
    let stopped = machine.assess(false).await.unwrap();
    let cancel = CancellationToken::new();
    let record = |_: &str, phase: &str| machine.0.phases.borrow_mut().push(phase.to_owned());
    let pending = machine.provision(&stopped, &cancel, &record);
    tokio::pin!(pending);
    tokio::select! {
        biased;
        result = &mut pending => panic!("reported completion before Docker answered: {result:?}"),
        _ = tokio::task::yield_now() => {}
    }
    assert_eq!(
        *machine.0.phases.borrow(),
        ["authorization", "start_engine", "check_access"]
    );
    cancel.cancel();
    assert_eq!(code(&pending.await.unwrap_err()), "OP_CANCELED");
}
