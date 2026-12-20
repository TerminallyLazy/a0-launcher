import { byId } from "../component-utils.js";

function launcherUpdateControl(update, actions = {}) {
  switch (update?.state) {
    case "up-to-date":
    case "error":
      return { label: "Check for updates", run: actions.checkLauncherUpdate };
    case "checking":
      return { label: "Checking..." };
    case "update-available":
      return { label: "Download update", run: actions.downloadLauncherUpdate, primary: true };
    case "downloading": {
      const progress = Math.min(1, Math.max(0, update.progress || 0));
      return { label: `Downloading ${Math.floor(progress * 100)}%` };
    }
    case "downloaded":
      return { label: update.button || "Install update", run: actions.installLauncherUpdate, primary: true };
    case "installing":
      return { label: "Preparing update..." };
    default:
      return null;
  }
}

function isDockerHubRateLimit(progress) {
  const errorCode = typeof progress?.errorCode === "string" ? progress.errorCode : "";
  const message = `${progress?.error || ""} ${progress?.detail || ""} ${progress?.message || ""}`.trim();
  return errorCode === "DOCKER_PULL_RATE_LIMIT" || /docker hub pull limit reached/i.test(message);
}

function progressActionsForState(state) {
  const progress = state?.progress || null;
  if (progress?.status !== "failed") return [];
  if (isDockerHubRateLimit(progress)) {
    return [
      { id: "docker-login", label: "Docker Login", emphasis: "primary" },
      { id: "retry-install", label: "Retry", emphasis: "secondary", disabled: !progress?.targetTag }
    ];
  }
  return [];
}

function render(state) {
  const updateBtn = byId("launcherUpdateBtn");
  if (!updateBtn) return;
  const control = launcherUpdateControl(state?.meta?.launcherUpdate, window.dockerManagerActions);
  updateBtn.classList.toggle("is-hidden", !control);
  updateBtn.classList.toggle("confirm", !!control?.primary);
  updateBtn.setAttribute("aria-hidden", control ? "false" : "true");
  updateBtn.tabIndex = control ? 0 : -1;
  updateBtn.disabled = !control?.run;
  updateBtn.onclick = control?.run || null;
  if (control && updateBtn.textContent !== control.label) updateBtn.textContent = control.label;
}

function bindActions() {
  const refreshBtn = byId("refreshBtn");

  if (refreshBtn && !refreshBtn.dataset.bound) {
    refreshBtn.dataset.bound = "1";
    refreshBtn.addEventListener("click", () => window.dockerManagerActions?.refresh?.());
  }
}

if (typeof window !== "undefined" && typeof document !== "undefined") {
  window.addEventListener("dm:state", (e) => {
    bindActions();
    render(e.detail || {});
  });

  bindActions();
  if (window.__dmLastState) render(window.__dmLastState);
}

export {
  isDockerHubRateLimit,
  progressActionsForState
};
