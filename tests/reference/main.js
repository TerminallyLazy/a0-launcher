'use strict';

// Frozen comparison fixture. The installed service is in src/service.
// Never let this older entry point take ownership of a real profile.
if (typeof module === 'object' && require.main === module && process.env.A0_LAUNCHER_SMOKE !== '1') {
  throw new Error('Reference service is available only in synthetic tests.');
}

// stdout is reserved for the Rune service protocol. Even dependency logging
// must stay off the reply stream.
const { Console } = require('node:console');
global.console = new Console(process.stderr);
const { version: APP_VERSION } = require('../../package.json');
const { getUserDataPath } = require('./platform');
const { resolveContent } = require('./content');
const { createUpdater, getRelease } = require('./launcher_updater');
const { cleanupWindowsInstaller } = require('./launcher_updater_artifacts');
const { InstanceBrowser } = require('./instance_browser');
const native = require('./native');
const PACKAGED = process.env.A0_LAUNCHER_PACKAGED === '1';
const SMOKE = process.env.A0_LAUNCHER_SMOKE === '1';
const path = require('node:path');
const os = require('node:os');
const fs = require('node:fs/promises');
const fsSync = require('node:fs');
const childProcess = require('node:child_process');
const dockerManager = require('./docker_manager');
const developerProjects = require('./developer_projects');
const {
  normalizeInstanceColor,
  normalizeInstanceIcon,
  normalizeHttpUrl,
  instanceUiSectionUrl,
  instanceUiSectionScript,
  isAllowedLocalInstanceUrl,
  isAllowedRemoteInstanceUrl,
  isAllowedInstanceTabNavigationUrl,
  makeTabKey,
  resolveInstanceCredentials,
  makeTabsSnapshot,
  reorderAttachedInstanceTabs,
  isInstanceTabVisible,
  instanceShortcutAction
} = require('./instance_tabs');
const {
  hostAccessMatchesGateway,
  hostAccessInstanceKey,
  normalizeHostAccessSettings,
  resolveInstanceHostAccess
} = require('./host_access');
const {
  HostGatewaySupervisor,
  coreCapabilitiesSupportLauncher,
  gatewayHelpSupportsLauncher,
  gatewayHostUrl,
  launcherGatewayId,
  publicGatewayStatus
} = require('./host_gateway');
const {
  systemPreferences,
  ensureMacAccessibilityPermission,
  ensureMacMicrophonePermission,
  localizeMacPermissionStatus,
  macAccessibilityPermissionMessage,
  macMicrophonePermissionMessage
} = require('./macos_permissions');
const {
  A0_CLI_RELEASE_API_URL,
  normalizeA0CliVersion,
  runA0CliInstaller,
  runA0CliUpdate,
  shouldInstallA0Cli
} = require('./a0_cli_install');
const {
  A0TagController,
  A0TagOverlay,
  GnomeA0TagShortcut,
  a0TagLeaseReadiness,
  cancelA0TagMicrophone,
  getA0TagMicrophoneStatus,
  normalizeA0TagConfig,
  normalizeProfiles,
  runA0TagMicrophone
} = require('./a0_tag');

const OPEN_UI_READY_TIMEOUT_MS = 20_000;
const OPEN_UI_READY_INTERVAL_MS = 450;
const HOST_BROWSER_PREPARE_TIMEOUT_MS = 75_000;
const COMPUTER_USE_RESUME_TTL_MS = 120_000;
const MAC_ACCESSIBILITY_SETUP_TIMEOUT_MS = 115000;

// Constants
const DEFAULT_GITHUB_REPO = 'TerminallyLazy/a0-launcher';
const BUILD_INFO_FILE = path.join(__dirname, 'build-info.json');
const GITHUB_REPO_ENV_VAR = 'A0_LAUNCHER_GITHUB_REPO';
const LOCAL_REPO_ENV_VAR = 'A0_LAUNCHER_LOCAL_REPO';
const USE_LOCAL_CONTENT_ENV_VAR = 'A0_LAUNCHER_USE_LOCAL_CONTENT';
const PUBLIC_RESOURCE_LINKS = Object.freeze({
  docs: 'https://www.agent-zero.ai/p/docs/',
  apiDashboard: 'https://www.agent-zero.ai/p/community/api-dashboard/',
  support: 'https://discord.gg/8bz37YKSwT'
});
// The main Launcher document alone may authorize a developer project.
const PROJECT_OWNER = 1;

function isTruthyEnv(value) {
  const v = (value || '').trim().toLowerCase();
  return v === '1' || v === 'true' || v === 'yes' || v === 'on';
}

function normalizeGithubRepo(value) {
  const v = (value || '').trim();
  if (!v) return '';
  const cleaned = v.endsWith('.git') ? v.slice(0, -4) : v;
  if (/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(cleaned)) return cleaned;

  // HTTPS GitHub URL (with optional credentials and optional .git suffix)
  const httpsMatch = cleaned.match(/github\.com\/([A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+)(?:\.git)?$/);
  if (httpsMatch?.[1]) return httpsMatch[1].replace(/\.git$/, '');

  // SSH GitHub URL (git@github.com:owner/repo.git)
  const sshMatch = cleaned.match(/github\.com:([A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+)(?:\.git)?$/);
  if (sshMatch?.[1]) return sshMatch[1].replace(/\.git$/, '');

  return '';
}

function getGithubRepo() {
  const fromEnv = normalizeGithubRepo(process.env[GITHUB_REPO_ENV_VAR]);
  if (!PACKAGED && fromEnv) return fromEnv;

  try {
    const raw = fsSync.readFileSync(BUILD_INFO_FILE, 'utf8');
    const parsed = JSON.parse(raw);
    const fromFile = normalizeGithubRepo(parsed?.githubRepo);
    if (fromFile) return fromFile;
  } catch {
    // ignore
  }

  return DEFAULT_GITHUB_REPO;
}

async function takeComputerUseResume() {
  if (process.platform !== 'darwin') return null;
  try {
    // Rune preserves argv across relaunches. Only resume the single handoff
    // created by the exact host Rune just replaced, never an ordinary launch.
    const raw = await fs.readFile(RESUME_FILE, 'utf8');
    await fs.unlink(RESUME_FILE);
    const { hostPid, time, kind, id } = JSON.parse(raw);
    if (!Number.isSafeInteger(hostPid) || hostPid <= 0 || String(hostPid) !== process.env.RUNE_RELAUNCH_AFTER) return null;
    if (!Number.isSafeInteger(time)) return null;
    const age = Date.now() - time;
    if (age < 0 || age >= COMPUTER_USE_RESUME_TTL_MS) return null;
    if (kind !== 'local' && kind !== 'remote') return null;
    return typeof id === 'string' && /^[A-Za-z0-9._:-]{1,256}$/.test(id) ? { kind, id } : null;
  } catch {
    return null;
  }
}

function isLocalRepoContentDir(dir) {
  try {
    const appIndex = path.join(dir, 'app', 'index.html');
    const pkg = path.join(dir, 'package.json');
    return fsSync.existsSync(appIndex) && fsSync.existsSync(pkg);
  } catch {
    return false;
  }
}

function resolveLocalRepoDir() {
  if (PACKAGED && !SMOKE) return '';
  const rawPath = (process.env[LOCAL_REPO_ENV_VAR] || '').trim();
  const useLocalFromCwd = isTruthyEnv(process.env[USE_LOCAL_CONTENT_ENV_VAR]);
  const useCwdFallback = useLocalFromCwd || !PACKAGED;

  const candidates = [];
  if (rawPath) candidates.push(path.resolve(process.cwd(), rawPath));
  if (useCwdFallback) candidates.push(process.cwd());

  if (!PACKAGED) candidates.push(path.resolve(__dirname, '..'));

  for (const dir of candidates) {
    if (isLocalRepoContentDir(dir)) {
      return dir;
    }
  }

  return '';
}

const LOCAL_REPO_DIR = resolveLocalRepoDir();
const USING_LOCAL_CONTENT = !!LOCAL_REPO_DIR;
let pendingComputerUseResume = null;

const GITHUB_REPO = getGithubRepo();
const USER_DATA_DIR = getUserDataPath();
const DOWNLOADS = process.env.A0_LAUNCHER_DOWNLOADS || path.join(os.homedir(), 'Downloads');
const RESUME_FILE = path.join(USER_DATA_DIR, 'resume-computer-use.json');
let content = null;
let showingApp = false;
let closing = false;
let launcherUpdate = { state: 'idle' };
let projectDirty = false;
let instanceTabs = new Map();
let activeInstanceTabId = '';
let instanceTabBounds = null;
let instanceTabSeq = 0;
let a0CliEnsurePromise = null;
let a0CliEnsureState = 'idle';
let a0CliResolvedBinary = '';
let a0CliCommandBinary = '';
let pausedGatewayTabs = null;
const pendingComputerUseSetup = new Set();
let a0TagController = null;
let gnomeA0TagShortcut = null;
let a0TagRuntime = {
  shortcut: 'CommandOrControl+Shift+Enter',
  status: 'disabled',
  message: 'Disabled',
  profiles: [],
  running: false
};

const hostGatewaySupervisor = new HostGatewaySupervisor({
  onStatus(leaseKey, status) {
    const tab = instanceTabForGatewayLease(leaseKey);
    if (!tab) return;
    const displayStatus = process.platform === 'darwin'
      ? localizeMacPermissionStatus(status, { isPackaged: PACKAGED })
      : status;
    tab.hostAccess = {
      ...(tab.hostAccess || {}),
      ...displayStatus,
      config: tab.hostAccessConfig || null
    };
    sendInstanceTabsEvent();
    void maybeStartComputerUseSetup(tab, displayStatus);
  },
  onConfig(leaseKey, gateway) {
    void persistGatewayConfigForTab(leaseKey, gateway);
  }
});


const updater = SMOKE ? null : createUpdater({
  repo: GITHUB_REPO,
  version: APP_VERSION,
  packaged: PACKAGED,
  userDataPath: USER_DATA_DIR,
  publish: publishLauncherUpdate,
  canInstall: () => !projectDirty,
  async beforeInstall() {
    const resume = await pauseHostGatewaysForCli();
    try {
      await runA0CliUpdate(await ensureA0CliInstalled());
    } catch {
      console.warn('[launcher] CLI update failed. Continuing with Launcher update.');
    }
    return resume;
  }
});

native.on('app.quitCancelled', () => { void updater?.quitCancelled(); });

function publishLauncherUpdate(status) {
  launcherUpdate = { ...status, readyToContinue: !!content };
  native.post('startup.update', launcherUpdate);
  if (showingApp) {
    native.publish('launcher-update-status', launcherUpdate);
    if (status.state === 'update-available') native.publish('launcher-update-available', launcherUpdate);
  }
}

async function continueToAppContent() {
  if (!content || showingApp) return { ok: false };
  showingApp = true;
  try {
    await native.request('startup.open', { root: content.root });
  } catch (error) {
    showingApp = false;
    native.post('startup.error', { message: 'Cannot load the Launcher interface.' });
    throw error;
  }
  if (!SMOKE) {
    void a0TagController?.sync?.().catch(() => {});
    scheduleRuntimeSetupResume();
    scheduleComputerUseSetupResume();
  }
  return { ok: true };
}

native.handle('get-app-version', () => APP_VERSION);
native.handle('get-launcher-update-status', () => launcherUpdate);
native.handle('developer-project-dirty', (_, dirty) => {
  if (typeof dirty !== 'boolean' || projectDirty === dirty) return;
  projectDirty = dirty;
  native.post('project.dirty', { dirty });
});
native.handle('get-content-version', () => content?.version || 'unknown');
native.handle('get-shell-icon-data-url', async () =>
  'data:image/png;base64,' + (await fs.readFile(path.join(__dirname, 'assets', 'icon.png'))).toString('base64'));
native.handle('check-launcher-update', () => updater.check({ userInitiated: true }));
native.handle('begin-launcher-update', () => {
  if (launcherUpdate.state === 'downloaded') return updater.install();
  if (launcherUpdate.state === 'update-available') return updater.download();
  return updater.check({ userInitiated: true });
});
native.handle('download-launcher-update', () => updater.download());
native.handle('install-launcher-update', () => updater.install());
native.handle('launcher-debug-reinstall', (_, payload) => updater.debugReinstall(payload?.version));
native.handle('continue-after-launcher-update', continueToAppContent);

function choose(owner, options, save = false) {
  return native.request('dialog', { ...options, owner, save });
}

function openExternal(url) {
  return native.request('openExternal', { url });
}

function isPlainObject(value) {
  return !!value && typeof value === 'object' && !Array.isArray(value);
}

function isAllowedLocalUrl(value) {
  return isAllowedLocalInstanceUrl(value);
}

function isAllowedHttpUrl(value) {
  return isAllowedRemoteInstanceUrl(value);
}

function getPublicResourceUrl(id) {
  const key = typeof id === 'string' ? id.trim() : '';
  const url = PUBLIC_RESOURCE_LINKS[key] || '';
  return normalizeHttpUrl(url);
}

async function openPublicResourceLink(id) {
  const url = getPublicResourceUrl(id);
  if (!url) {
    const error = new Error('Unknown Agent Zero resource link.');
    error.code = 'INVALID_RESOURCE_LINK';
    throw error;
  }
  await openExternal(url);
  return { opened: true };
}

function hostAccessIdentity(tab) {
  if (tab?.kind === 'remote') {
    const id = String(tab.instanceId || '').trim();
    return id ? { kind: 'remote', id } : null;
  }
  const id = String(tab?.containerId || '').trim();
  return id ? { kind: 'local', id } : null;
}

function hostGatewayLeaseKey(tab) {
  const identity = hostAccessIdentity(tab);
  return identity ? `${identity.kind}:${identity.id}` : String(tab?.key || tab?.id || '');
}

function instanceTabForGatewayLease(leaseKey) {
  const key = String(leaseKey || '');
  for (const tab of instanceTabs.values()) {
    if (hostGatewayLeaseKey(tab) === key) return tab;
  }
  return null;
}

function hostAccessStatus(state, options = {}) {
  return publicGatewayStatus({
    state,
    hostLabel: options.hostLabel || os.hostname(),
    message: options.message || '',
    code: options.code || '',
    retryable: options.retryable === true,
    suppressed: options.suppressed === true
  });
}

function setTabHostAccess(tab, status, config = tab?.hostAccessConfig || null) {
  if (!tab || !instanceTabs.has(tab.id)) return;
  tab.hostAccessConfig = config;
  tab.hostAccess = {
    ...status,
    config
  };
  sendInstanceTabsEvent();
}

function publicHostAccessSettings(value) {
  const settings = normalizeHostAccessSettings(value);
  return {
    version: 1,
    onboardingComplete: settings.onboardingComplete,
    defaults: settings.defaults,
    instances: settings.instances
  };
}

function publicA0TagState(value) {
  const runtime = a0TagController?.snapshot?.() || a0TagRuntime;
  const allowedStatuses = new Set([
    'disabled',
    'waiting_for_instance',
    'waiting_for_gateway',
    'needs_computer_use',
    'needs_cli_update',
    'shortcut_conflict',
    'ready',
    'running',
    'error'
  ]);
  return {
    config: normalizeA0TagConfig(value),
    shortcut: 'CommandOrControl+Shift+Enter',
    status: allowedStatuses.has(runtime?.status) ? runtime.status : 'error',
    message: String(runtime?.message || '').slice(0, 512),
    profiles: normalizeProfiles(runtime?.profiles),
    running: runtime?.running === true
  };
}

function gatewayIdForTab(settings, tab) {
  const identity = hostAccessIdentity(tab);
  return identity ? launcherGatewayId(settings?.installationId) : '';
}

function gatewayHostForTab(tab) {
  return gatewayHostUrl(tab?.gatewayHost || tab?.url);
}

function a0TagTabForInstanceKey(instanceKey) {
  const key = String(instanceKey || '').trim();
  if (!key) return null;
  for (const tab of instanceTabs.values()) {
    if (hostGatewayLeaseKey(tab) === key && tab?.browser && !tab.browser.isDestroyed?.()) {
      return tab;
    }
  }
  return null;
}

function resolveA0TagLease(instanceKey) {
  const tab = a0TagTabForInstanceKey(instanceKey);
  const readiness = a0TagLeaseReadiness(tab, process.platform);
  if (!readiness.ready) return readiness;
  const gateway = tab.hostAccess.gateway;
  const leaseKey = hostGatewayLeaseKey(tab);
  return {
    ...readiness,
    tab,
    leaseKey,
    leaseToken: `${leaseKey}:${Number(tab.a0TagLeaseVersion) || 0}:${String(gateway.id || '')}`
  };
}

async function requestA0TagGateway(instanceKey, payload, options = {}) {
  const lease = resolveA0TagLease(instanceKey);
  if (!lease.ready) {
    const error = new Error(lease.message);
    error.code = lease.code;
    throw error;
  }
  return await hostGatewaySupervisor.request(lease.leaseKey, payload, {
    ...options,
    statusOnError: false
  });
}

function a0TagVoiceLease(instanceKey) {
  const initial = resolveA0TagLease(instanceKey);
  if (!initial.ready) {
    const error = new Error(initial.message);
    error.code = initial.code;
    throw error;
  }
  if (process.platform === 'linux' && !isInstanceTabVisible(initial.tab, activeInstanceTabId, instanceTabBounds)) {
    const error = new Error('Select the A0 Tag Instance tab or show its detached page before using the microphone.');
    error.code = 'A0_TAG_MICROPHONE_TAB_HIDDEN';
    throw error;
  }
  return initial;
}

async function transcribeA0TagMicrophone(instanceKey, signal) {
  const initial = a0TagVoiceLease(instanceKey);
  if (process.platform === 'darwin') {
    const permission = await ensureMacMicrophonePermission(systemPreferences, { prompt: true });
    if (!permission.granted) {
      const error = new Error(macMicrophonePermissionMessage({ isPackaged: PACKAGED }));
      error.code = 'A0_TAG_MICROPHONE_PERMISSION_REQUIRED';
      throw error;
    }
  }
  if (signal?.aborted) return { cancelled: true };
  if (resolveA0TagLease(instanceKey).leaseToken !== initial.leaseToken) {
    throw new Error('The selected Instance lease changed before recording.');
  }
  const result = await runA0TagMicrophone(initial.tab.browser);
  const current = resolveA0TagLease(instanceKey);
  if (!current.ready || current.leaseToken !== initial.leaseToken) {
    const error = new Error('The selected Instance lease changed before the transcript was ready.');
    error.code = 'A0_TAG_LEASE_CHANGED';
    throw error;
  }
  return result;
}

async function a0TagMicrophoneStatus(instanceKey) {
  const initial = a0TagVoiceLease(instanceKey);
  const result = await getA0TagMicrophoneStatus(initial.tab.browser);
  const current = resolveA0TagLease(instanceKey);
  if (!current.ready || current.leaseToken !== initial.leaseToken) {
    const error = new Error('The selected Instance lease changed while checking Whisper STT.');
    error.code = 'A0_TAG_LEASE_CHANGED';
    throw error;
  }
  return result;
}

async function cancelA0TagInstanceMicrophone(instanceKey) {
  const tab = a0TagTabForInstanceKey(instanceKey);
  return tab ? await cancelA0TagMicrophone(tab.browser) : false;
}

async function selectA0TagAttachments(kind, parentWindow) {
  const folder = kind === 'folder';
  const result = await choose(parentWindow?.id || parentWindow, {
    title: folder ? 'Attach folder to Agent Zero' : 'Attach files to Agent Zero',
    buttonLabel: folder ? 'Attach folder' : 'Attach',
    properties: folder ? ['openDirectory'] : ['openFile', 'multiSelections']
  });
  return result.canceled ? [] : result.filePaths;
}

async function a0CliSupportsTag(cli) {
  const { status, stdout, stderr } = await probeA0Cli(cli, ['headless', '--help']);
  const help = `${stdout}\n${stderr}`;
  return status === 0 && ['--launcher-tag', '--agent-profile', '--attachment-ref']
    .every((flag) => help.includes(flag));
}

async function resolveA0TagLaunch(instanceKey) {
  const initial = resolveA0TagLease(instanceKey);
  if (!initial.ready) {
    const error = new Error(initial.message);
    error.code = initial.code;
    throw error;
  }
  const cli = await findA0CliBinary({ requireGateway: true });
  if (!await a0CliSupportsTag(cli)) {
    const error = new Error('Update A0 CLI to use A0 Tag.');
    error.code = 'CLI_UPDATE_REQUIRED';
    throw error;
  }
  const workspace = await resolveTabHostWorkspace(initial.tab, initial.tab.hostAccessConfig || {});
  if (!workspace.path) {
    const error = new Error('The selected Instance has no available Host access workspace.');
    error.code = 'HOST_FOLDER_REQUIRED';
    throw error;
  }
  const credentials = await instanceCredentialsForCliTarget(initial.tab);
  const current = resolveA0TagLease(instanceKey);
  if (!current.ready || current.leaseToken !== initial.leaseToken) {
    const error = new Error('The selected Instance lease changed while A0 Tag was preparing.');
    error.code = 'A0_TAG_LEASE_CHANGED';
    throw error;
  }
  const host = gatewayHostForTab(current.tab);
  return {
    cli,
    host,
    workspace: workspace.path,
    env: a0CliLaunchEnv(host, credentials),
    leaseToken: current.leaseToken
  };
}

function publishA0TagRuntime(runtime) {
  a0TagRuntime = runtime && typeof runtime === 'object' ? runtime : a0TagRuntime;
  if (!showingApp) return;
  void dockerManager.getDockerManagerState().then((state) => {
    sendDockerManagerEvent('docker-manager:state', sanitizeDockerManagerState(state));
  }).catch(() => {});
}

async function a0CliSupportsGateway(cli) {
  return gatewayHelpSupportsLauncher(await probeA0Cli(cli, ['gateway', '--help']));
}

async function coreSupportsLauncherGateway(host) {
  let endpoint;
  try {
    endpoint = new URL(`${String(host || '').replace(/\/+$/, '')}/api/plugins/_a0_connector/v1/capabilities`).href;
  } catch {
    return false;
  }
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 5000);
  timer.unref?.();
  try {
    const response = await fetch(endpoint, {
      method: 'POST',
      headers: { accept: 'application/json', 'user-agent': `A0-Launcher/${APP_VERSION}` },
      signal: controller.signal
    });
    if (!response.ok) return false;
    return coreCapabilitiesSupportLauncher(await response.json());
  } finally {
    clearTimeout(timer);
  }
}

async function resolveTabHostWorkspace(tab, config) {
  if (tab?.kind === 'local' && tab.containerId) {
    try {
      const storage = await dockerManager.getLocalInstanceStorageFolder(tab.containerId);
      const mountedFolder = existingDirectoryPath(storage?.path);
      if (mountedFolder) {
        return { path: mountedFolder, source: 'instance_workspace' };
      }
    } catch (error) {
      if (error?.code !== 'WORKSPACE_FOLDER_UNAVAILABLE') throw error;
    }
  }
  const configuredFolder = existingDirectoryPath(config?.folder);
  return configuredFolder
    ? { path: configuredFolder, source: 'configured' }
    : { path: '', source: '' };
}

async function persistGatewayConfigForTab(leaseKey, gateway) {
  const tab = instanceTabForGatewayLease(leaseKey);
  const identity = hostAccessIdentity(tab);
  if (!tab || !identity || !gateway || typeof gateway !== 'object') return;
  const current = tab.hostAccessConfig || {};
  const configurationMatches = hostAccessMatchesGateway(current, gateway);
  if (tab.gatewayConfigSynchronized !== true) {
    if (configurationMatches) tab.gatewayConfigSynchronized = true;
    return;
  }
  const next = {
    ...current,
    masterEnabled: gateway.master_enabled !== false,
    scopes: gateway.scopes && typeof gateway.scopes === 'object'
      ? gateway.scopes
      : current.scopes
  };
  const unchanged = current.masterEnabled === next.masterEnabled &&
    JSON.stringify(current.scopes || {}) === JSON.stringify(next.scopes || {});
  tab.hostAccessConfig = next;
  if (tab.hostAccess) tab.hostAccess.config = next;
  if (unchanged) return;
  try {
    await dockerManager.setInstanceHostAccess(identity.kind, identity.id, next);
  } catch (error) {
    console.error('[host-gateway] unable to persist gateway scope state', error);
  }
}

function liveGatewayTab(tab) {
  return !!tab && !closing && instanceTabs.get(tab.id) === tab && !tab.browser?.isDestroyed?.();
}

function gatewaySuppressed(tab) {
  return tab.hostAccess?.suppressed === true || hostGatewaySupervisor.isSuppressed(hostGatewayLeaseKey(tab));
}

async function pauseHostGatewaysForCli({ retryMissing = false } = {}) {
  if (pausedGatewayTabs) throw new Error('CLI maintenance is already in progress.');
  const paused = new Set();
  pausedGatewayTabs = paused;
  function resume() {
    if (pausedGatewayTabs !== paused) return;
    pausedGatewayTabs = null;
    for (const tab of paused) {
      if (liveGatewayTab(tab) && !gatewaySuppressed(tab)) {
        void restartHostGatewayForTab(tab);
      }
    }
  }
  try {
    for (const tab of instanceTabs.values()) {
      const status = hostGatewaySupervisor.statusFor(hostGatewayLeaseKey(tab));
      if (status.suppressed || !liveGatewayTab(tab)) continue;
      const starting = tab.a0TagLeaseVersion && tab.hostAccess?.state === 'connecting';
      const running = (status.connected || status.state === 'connecting') && !status.retryable;
      if (!starting && !running && !(retryMissing && tab.hostAccess?.code === 'CLI_UPDATE_REQUIRED')) continue;
      paused.add(tab);
      tab.a0TagLeaseVersion = (Number(tab.a0TagLeaseVersion) || 0) + 1;
      setTabHostAccess(tab, hostAccessStatus('connecting', { message: 'Updating A0 CLI…' }));
    }
    hostGatewaySupervisor.stopAll('cli_update', { preserveSuppression: true });
    await hostGatewaySupervisor.waitForStopped(8500);
    return resume;
  } catch (error) {
    resume();
    throw error;
  }
}

async function startHostGatewayForTab(tab, { force = false } = {}) {
  if (!liveGatewayTab(tab)) return null;
  if (tab.hostAccess?.suppressed || tab.canReload === false) return tab.hostAccess;
  const version = (Number(tab.a0TagLeaseVersion) || 0) + 1;
  tab.a0TagLeaseVersion = version;
  if (pausedGatewayTabs) {
    pausedGatewayTabs.add(tab);
    return tab.hostAccess;
  }
  // A newer launch owns the same tab after settings change. The earlier
  // launch may still be waiting on the old workspace, CLI or credentials.
  const current = () => liveGatewayTab(tab) && tab.a0TagLeaseVersion === version && !pausedGatewayTabs;
  const identity = hostAccessIdentity(tab);
  if (!identity) {
    setTabHostAccess(tab, hostAccessStatus('error', {
      code: 'INSTANCE_NOT_FOUND',
      message: 'This tab has no stable Instance identity.'
    }), null);
    return null;
  }

  let settings;
  try {
    settings = await dockerManager.getHostAccessSettings();
  } catch {
    if (current()) setTabHostAccess(tab, hostAccessStatus('error', {
      code: 'HOST_SETTINGS_UNAVAILABLE',
      message: 'Unable to read Host access settings.',
      retryable: true
    }));
    return null;
  }
  if (!current()) return null;
  const config = resolveInstanceHostAccess(settings, identity, tab.hostAccessConfig);
  tab.hostAccessConfig = config;
  tab.computerUseSetupStarted = false;
  tab.gatewayConfigSynchronized = false;
  if (pendingComputerUseSetup.delete(config.key)) tab.forcePromptComputerUseSetup = true;
  if (!config.configured) {
    setTabHostAccess(tab, hostAccessStatus('disconnected', {
      message: identity.kind === 'remote' ? 'Using the remote machine.' : 'This computer is not connected.'
    }), config);
    return null;
  }

  let workspace;
  try {
    workspace = await resolveTabHostWorkspace(tab, config);
  } catch (error) {
    if (!current()) return null;
    setTabHostAccess(tab, hostAccessStatus('error', {
      code: error?.code || 'WORKSPACE_LOOKUP_FAILED',
      message: error?.message || 'Unable to resolve the host workspace.',
      retryable: true
    }), config);
    return null;
  }
  if (!current()) return null;
  if (!workspace.path) {
    setTabHostAccess(tab, hostAccessStatus('needs_action', {
      code: 'HOST_FOLDER_REQUIRED',
      message: 'Choose a local folder for files and commands.'
    }), config);
    return null;
  }

  try {
    await ensureA0CliInstalled();
  } catch {
    // The capability check below reports the actionable Host access state.
  }
  if (!current()) return null;

  const cli = await findCompatibleA0CliBinary();
  if (!current()) return null;
  if (!cli) {
    setTabHostAccess(tab, hostAccessStatus('needs_action', {
      code: 'CLI_UPDATE_REQUIRED',
      message: 'Launcher Host access could not be prepared. Update A0 CLI, then retry.'
    }), config);
    return null;
  }

  const host = gatewayHostForTab(tab);
  try {
    const supported = host && await coreSupportsLauncherGateway(host);
    if (!current()) return null;
    if (!supported) {
      setTabHostAccess(tab, hostAccessStatus('needs_action', {
        code: 'CORE_UPDATE_REQUIRED',
        message: 'Update this Agent Zero Instance to use Host access.'
      }), config);
      return null;
    }
  } catch (error) {
    if (!current()) return null;
    setTabHostAccess(tab, hostAccessStatus('error', {
      code: 'CORE_UNREACHABLE',
      message: error?.message || 'Unable to check Agent Zero gateway support.',
      retryable: true
    }), config);
    return null;
  }

  let credentials;
  try {
    credentials = await instanceCredentialsForCliTarget(tab);
  } catch (error) {
    if (!current()) return null;
    setTabHostAccess(tab, hostAccessStatus('needs_action', {
      code: error?.code || 'CREDENTIALS_UNREADABLE',
      message: error?.message || 'Saved Instance credentials could not be read.'
    }), config);
    return null;
  }
  if (!current() || gatewaySuppressed(tab)) return null;
  const launch = {
    cli,
    host,
    workspace: workspace.path,
    gatewayId: gatewayIdForTab(settings, tab),
    hostLabel: os.hostname() || 'Launcher host',
    masterEnabled: config.masterEnabled,
    scopes: config.scopes,
    browserSelection: config.browserSelection,
    env: a0CliLaunchEnv(host, credentials)
  };
  config.folder = workspace.path;
  config.folderSource = workspace.source;
  tab.hostAccessConfig = config;
  const status = hostGatewaySupervisor.start(hostGatewayLeaseKey(tab), launch, { force });
  setTabHostAccess(tab, status, config);
  return status;
}

async function restartHostGatewayForTab(tab) {
  if (!liveGatewayTab(tab)) return null;
  const leaseKey = hostGatewayLeaseKey(tab);
  if (gatewaySuppressed(tab)) {
    const version = tab.a0TagLeaseVersion;
    let settings;
    try {
      settings = await dockerManager.getHostAccessSettings();
    } catch {
      return tab.hostAccess;
    }
    if (!liveGatewayTab(tab) || tab.a0TagLeaseVersion !== version || !gatewaySuppressed(tab)) return null;
    const identity = hostAccessIdentity(tab);
    const config = identity
      ? resolveInstanceHostAccess(settings, identity, tab.hostAccessConfig)
      : tab.hostAccessConfig;
    const status = {
      ...hostGatewaySupervisor.statusFor(leaseKey),
      message: 'Disconnected for this tab. Reconnect here or close and reopen the tab.',
      suppressed: true
    };
    setTabHostAccess(tab, status, config);
    return status;
  }
  hostGatewaySupervisor.stop(leaseKey, 'settings_changed');
  setTabHostAccess(tab, hostAccessStatus('connecting', {
    message: 'Updating Host access…'
  }), tab.hostAccessConfig || null);
  return await startHostGatewayForTab(tab, { force: true });
}

function gatewaySupportsComputerUseSetup(status = {}) {
  return Array.isArray(status?.gateway?.features) &&
    status.gateway.features.includes('computer_use_setup_v1');
}

function setComputerUseSetupStatus(tab, setup = {}) {
  if (!tab || !instanceTabs.has(tab.id)) return;
  const computerStatus = tab.hostAccess?.gateway?.status?.computer_use || {};
  tab.hostAccess = {
    ...(tab.hostAccess || {}),
    gateway: {
      ...(tab.hostAccess?.gateway || {}),
      status: {
        ...(tab.hostAccess?.gateway?.status || {}),
        computer_use: {
          ...computerStatus,
          setup: {
            ...(computerStatus.setup || {}),
            ...setup
          }
        }
      }
    }
  };
  sendInstanceTabsEvent();
}

async function prepareLauncherMacAccessibility(tab, { prompt = false } = {}) {
  if (process.platform !== 'darwin') return { granted: true, prompted: false };
  if (tab?.macAccessibilitySetupPromise) return await tab.macAccessibilitySetupPromise;
  const pending = ensureMacAccessibilityPermission(systemPreferences, {
    prompt,
    timeoutMs: MAC_ACCESSIBILITY_SETUP_TIMEOUT_MS,
    onPrompt() {
      setComputerUseSetupStatus(tab, {
        state: 'accessibility_required',
        accessibility: 'required',
        message: macAccessibilityPermissionMessage({ isPackaged: PACKAGED })
      });
    }
  });
  if (tab) tab.macAccessibilitySetupPromise = pending;
  try {
    return await pending;
  } finally {
    if (tab?.macAccessibilitySetupPromise === pending) tab.macAccessibilitySetupPromise = null;
  }
}

async function requestComputerUseSetup(tab, { prompt = false } = {}) {
  if (tab?.computerUseSetupRequestPromise) return await tab.computerUseSetupRequestPromise;
  const pending = hostGatewaySupervisor.request(
    hostGatewayLeaseKey(tab),
    { action: 'setup_computer_use', prompt },
    { timeoutMs: 150000 }
  );
  if (tab) tab.computerUseSetupRequestPromise = pending;
  try {
    return await pending;
  } finally {
    if (tab?.computerUseSetupRequestPromise === pending) tab.computerUseSetupRequestPromise = null;
  }
}

function signalComputerUseSetupDialog(tab) {
  if (!tab || !instanceTabs.has(tab.id)) return;
  tab.hostAccess = {
    ...(tab.hostAccess || {}),
    openComputerUseSetup: true
  };
  sendInstanceTabsEvent();
  tab.hostAccess.openComputerUseSetup = false;
}

async function maybeStartComputerUseSetup(tab, status = tab?.hostAccess || {}) {
  if (process.platform !== 'darwin' || !tab || !instanceTabs.has(tab.id)) return;
  const config = tab.hostAccessConfig || {};
  if (
    tab.computerUseSetupStarted ||
    config.configured !== true ||
    config.masterEnabled === false ||
    config.scopes?.computer_use !== true ||
    !gatewaySupportsComputerUseSetup(status)
  ) {
    return;
  }
  const computer = status?.gateway?.status?.computer_use || {};
  if (String(computer.backend_family || computer.backend_id || '').toLowerCase() !== 'macos') return;

  tab.computerUseSetupStarted = true;
  try {
    const forcePrompt = tab.forcePromptComputerUseSetup === true;
    const prompt = forcePrompt;
    tab.forcePromptComputerUseSetup = false;
    setComputerUseSetupStatus(tab, {
      state: 'checking',
      message: 'Checking macOS permissions…'
    });
    if (prompt || tab.openComputerUseSetupAfterRestart === true) {
      tab.openComputerUseSetupAfterRestart = false;
      signalComputerUseSetupDialog(tab);
    }
    if (prompt) {
      const accessibility = await prepareLauncherMacAccessibility(tab, { prompt: true });
      if (!accessibility.granted) return;
    }
    const result = await requestComputerUseSetup(tab, { prompt });
    if (result?.state === 'restart_required') signalComputerUseSetupDialog(tab);
  } catch (error) {
    console.warn('[host-gateway] Computer Use setup failed', error?.message || error);
  }
}

function disconnectHostGatewayForTab(tab) {
  if (!liveGatewayTab(tab)) return null;
  const leaseKey = hostGatewayLeaseKey(tab);
  const stopped = hostGatewaySupervisor.disconnect(leaseKey);
  // Disconnect is available while preparing a lease, before there is a
  // child for the supervisor to stop or remember as suppressed.
  if (!stopped && tab.hostAccess?.state !== 'connecting') return null;
  tab.a0TagLeaseVersion = (Number(tab.a0TagLeaseVersion) || 0) + 1;
  pausedGatewayTabs?.delete(tab);
  if (stopped) return hostGatewaySupervisor.statusFor(leaseKey);
  const status = hostAccessStatus('disconnected', { suppressed: true });
  setTabHostAccess(tab, status);
  return status;
}

async function reconnectHostGatewayForTab(tab) {
  if (!liveGatewayTab(tab) || !gatewaySuppressed(tab)) return null;
  const leaseKey = hostGatewayLeaseKey(tab);
  hostGatewaySupervisor.stop(leaseKey, 'user_reconnect');
  setTabHostAccess(tab, hostAccessStatus('connecting', {
    message: 'Reconnecting this computer…'
  }), tab.hostAccessConfig || null);
  return await startHostGatewayForTab(tab, { force: true });
}

function getInstanceTabsSnapshot() {
  return makeTabsSnapshot(instanceTabs, activeInstanceTabId);
}

function sendInstanceTabsEvent() {
  const snapshot = getInstanceTabsSnapshot();
  sendDockerManagerEvent('docker-manager:instanceTabs', snapshot);
  for (const tab of instanceTabs.values()) {
    if (tab.detached) native.publish('docker-manager:instanceTabs', snapshot, tab.id);
  }
  void a0TagController?.refresh?.().catch?.(() => {});
}

function updateOpenInstanceAppearance(kind, id, appearance = {}) {
  const cleanKind = kind === 'remote' ? 'remote' : 'local';
  const cleanId = String(id || '').trim();
  if (!cleanId) return;
  const color = normalizeInstanceColor(appearance?.color);
  const icon = normalizeInstanceIcon(appearance?.icon);
  let changed = false;
  for (const tab of instanceTabs.values()) {
    const matches = cleanKind === 'remote'
      ? tab.kind === 'remote' && tab.instanceId === cleanId
      : tab.kind !== 'remote' && tab.containerId === cleanId;
    if (!matches) continue;
    tab.color = color;
    tab.icon = icon;
    changed = true;
  }
  if (changed) sendInstanceTabsEvent();
}

function nextInstanceTabId() {
  instanceTabSeq += 1;
  return `instance-tab-${instanceTabSeq}`;
}

function sanitizeInstanceTabBounds(body) {
  const source = isPlainObject(body?.bounds) ? body.bounds : body;
  if (!isPlainObject(source)) return null;

  const readNumber = (key) => {
    const value = Number(source[key]);
    if (!Number.isFinite(value)) return null;
    return value;
  };

  const x = readNumber('x');
  const y = readNumber('y');
  const width = readNumber('width');
  const height = readNumber('height');

  if (x === null || y === null || width === null || height === null) return null;
  if (x < 0 || y < 0 || width < 80 || height < 80) return null;
  return { x, y, width, height };
}


function applyActiveInstanceTabBounds() {
  const tab = instanceTabs.get(activeInstanceTabId);
  const bounds = tab && !tab.detached && !(tab.loading && !tab.canReload) ? instanceTabBounds : null;
  native.post('instance.layout', { id: tab?.id || '', bounds });

  // Launcher occupies position 1. Detached tabs have no ordinal, and a
  // hidden Instance must leave keys to the foreground document.
  const attached = Array.from(instanceTabs.values()).filter(item => !item.detached);
  const limit = Math.min(9, attached.length + 1);
  for (const item of attached) {
    if (item.canReload) item.browser.setShortcutLimit(item === tab && bounds ? limit : 0);
  }
}

function applyDetachedInstanceBounds(tab) {
  if (!tab.detached) return;
  const visible = tab.detachedContentVisible !== false && !(tab.loading && !tab.canReload);
  native.post('instance.visibility', { id: tab.id, visible });
  if (tab.canReload) tab.browser.setShortcutLimit(visible ? 1 : 0);
}

function destroyInstanceTab(tab, reason = 'destroyed') {
  hostGatewaySupervisor.stop(hostGatewayLeaseKey(tab), reason);
  tab.browser.close();
}

function cleanupInstanceTabs() {
  for (const tab of instanceTabs.values()) {
    destroyInstanceTab(tab, 'app_cleanup');
  }
  instanceTabs = new Map();
  activeInstanceTabId = '';
  instanceTabBounds = null;
}

function firstEmbeddedInstanceTabId() {
  for (const tab of instanceTabs.values()) {
    if (!tab.detached) return tab.id;
  }
  return '';
}

async function openExternalIfSafe(url) {
  const normalized = normalizeHttpUrl(url);
  if (!normalized || !isAllowedRemoteInstanceUrl(normalized) || isAllowedLocalInstanceUrl(normalized)) {
    return { opened: false };
  }
  await openExternal(normalized);
  return { opened: true };
}

function createTabTargetError(code, message) {
  const error = new Error(message);
  error.code = code;
  return error;
}

function sanitizeInstanceTabTitle(value, fallback = 'Agent Zero') {
  const raw = typeof value === 'string' ? value.trim() : '';
  if (!raw) return fallback;
  return raw.replace(/\s+/g, ' ').slice(0, 80);
}

async function resolveInstanceUiTarget(body) {
  const request = isPlainObject(body) ? body : {};
  const kind = typeof request.kind === 'string' && request.kind.trim() ? request.kind.trim() : 'local';
  const section = typeof request.section === 'string' ? request.section.trim() : '';

  if (kind === 'remote') {
    const instanceId = typeof request.instanceId === 'string' && request.instanceId.trim()
      ? request.instanceId.trim()
      : typeof request.id === 'string'
        ? request.id.trim()
        : '';
    const remote = SMOKE ? smokeState().remoteInstances.find(r => r.id === instanceId) : await dockerManager.getRemoteInstance(instanceId);
    const url = normalizeHttpUrl(remote?.url);
    if (!url || !isAllowedRemoteInstanceUrl(url)) {
      throw createTabTargetError('INVALID_REMOTE_INSTANCE', 'Invalid remote instance');
    }
    const title = sanitizeInstanceTabTitle(remote?.name, 'Agent Zero');
    const target = {
      kind: 'remote',
      instanceId: typeof remote?.id === 'string' && remote.id ? remote.id : instanceId,
      containerId: '',
      title,
      color: normalizeInstanceColor(remote?.color),
      icon: normalizeInstanceIcon(remote?.icon),
      url
    };
    target.key = makeTabKey(target);
    return target;
  }

  if (kind !== 'local') {
    throw createTabTargetError('INVALID_INPUT', 'Invalid request');
  }

  const containerId = typeof request.containerId === 'string' ? request.containerId.trim() : '';
  if (containerId) {
    const url = instanceUiSectionUrl(await dockerManager.getContainerUiUrl(containerId, {
      timeoutMs: OPEN_UI_READY_TIMEOUT_MS,
      intervalMs: OPEN_UI_READY_INTERVAL_MS
    }), section);
    if (!url || !isAllowedLocalInstanceUrl(url)) {
      throw createTabTargetError('UI_UNAVAILABLE', 'Agent Zero is still starting. Try Open UI again in a moment.');
    }
    const target = {
      kind: 'local',
      instanceId: '',
      containerId,
      section,
      title: sanitizeInstanceTabTitle(request.title, 'Agent Zero'),
      color: normalizeInstanceColor(request.color),
      icon: normalizeInstanceIcon(request.icon),
      url
    };
    target.key = makeTabKey(target);
    return target;
  }

  const state = await dockerManager.refreshDockerManager({ forceRefresh: false });
  const url = instanceUiSectionUrl(state?.uiUrl, section);
  if (!url) {
    throw createTabTargetError('UI_UNAVAILABLE', 'Agent Zero UI is not available. Start a version first.');
  }
  if (!isAllowedLocalInstanceUrl(url)) {
    throw createTabTargetError('UI_UNAVAILABLE', 'Agent Zero UI URL is not available.');
  }

  const target = {
    kind: 'local',
    instanceId: '',
    containerId: '',
    section,
    title: sanitizeInstanceTabTitle(request.title, 'Agent Zero'),
    url
  };
  target.key = makeTabKey(target);
  return target;
}

function findInstanceTabByKey(key) {
  for (const tab of instanceTabs.values()) {
    if (tab.key === key) return tab;
  }
  return null;
}

function setActiveInstanceTab(id) {
  const tabId = typeof id === 'string' ? id : '';
  const tab = tabId ? instanceTabs.get(tabId) : null;
  if (!tab || tab.detached) {
    throw createTabTargetError('INSTANCE_NOT_FOUND', 'Instance tab not found.');
  }
  activeInstanceTabId = tabId;
  applyActiveInstanceTabBounds();
  sendInstanceTabsEvent();
  return getInstanceTabsSnapshot();
}

function selectInstanceHome() {
  activeInstanceTabId = '';
  applyActiveInstanceTabBounds();
  sendInstanceTabsEvent();
  return getInstanceTabsSnapshot();
}

function setInstanceTabOrder(orderedIds) {
  const reordered = reorderAttachedInstanceTabs(instanceTabs, orderedIds);
  if (!reordered) {
    throw createTabTargetError('INVALID_INPUT', 'Invalid Instance tab order.');
  }
  instanceTabs = reordered;
  sendInstanceTabsEvent();
  return getInstanceTabsSnapshot();
}

function getInstanceTabIdFromRequest(body) {
  if (!isPlainObject(body)) return '';
  if (typeof body.tabId === 'string') return body.tabId;
  if (typeof body.id === 'string') return body.id;
  return '';
}


function handleShortcut(surface, input) {
  const action = instanceShortcutAction(surface, input, instanceTabs, activeInstanceTabId, instanceTabBounds);
  if (!action) return;
  if (action.type === 'zoom') return action.tab.browser.zoom(action.delta);
  if (action.type === 'reload') return action.tab.browser.reloadIgnoringCache();
  if (action.type === 'select') {
    if (action.id) {
      setActiveInstanceTab(action.id);
      instanceTabs.get(action.id).browser.focus();
    } else {
      selectInstanceHome();
      native.post('window.focus', { id: 'main' });
    }
  }
}

native.handle('launcher-shortcut', ({ surface }, input) => handleShortcut(surface, input));

function attachInstanceTabEvents(tab) {
  tab.browser.on('event', event => {
    if (!instanceTabs.has(tab.id)) return;
    switch (event.type) {
      case 'loading':
        tab.loading = true;
        tab.favicon = '';
        break;
      case 'loaded':
      case 'failed':
        tab.loading = false;
        tab.canReload = true;
        if (event.url && isAllowedInstanceTabNavigationUrl(tab, event.url)) tab.url = event.url;
        applyActiveInstanceTabBounds();
        applyDetachedInstanceBounds(tab);
        break;
      case 'title':
        if (tab.titleLocked || !event.title) return;
        tab.title = sanitizeInstanceTabTitle(event.title);
        break;
      case 'favicon':
        if (tab.favicon === event.favicon) return;
        tab.favicon = event.favicon;
        break;
      case 'shortcut':
        return handleShortcut(tab.id, event.input);
      case 'external':
        if (!SMOKE) void openExternalIfSafe(event.url).catch(() => {});
        return;
      case 'destroyed':
        return closeInstanceTab(tab.id);
      default:
        return;
    }
    sendInstanceTabsEvent();
  });
}

native.on('document.ready', event => {
  if (event?.surface === 'main') developerProjects.closeDeveloperProjects(PROJECT_OWNER);
});
native.on('launcher.link', url => { if (!SMOKE) void openExternalIfSafe(url).catch(() => {}); });
native.on('window.closed', id => {
  const tab = instanceTabs.get(id);
  if (tab?.detached || tab?.detaching) closeInstanceTab(id);
});

function scheduleInstanceUiSection(tab, section) {
  const script = instanceUiSectionScript(section);
  const browser = tab?.browser;
  if (!script || !browser || browser.isDestroyed()) return;
  // Waiting for the WebUI's modal API must not stall the tab or its gateway.
  void browser.executeJavaScript(script).catch(() => {});
}

async function openInstanceTab(target) {
  if (closing || !showingApp) throw createTabTargetError('UI_UNAVAILABLE', 'Launcher is not available.');
  const existing = findInstanceTabByKey(target.key);
  if (existing) {
    existing.title = target.title || existing.title;
    existing.color = normalizeInstanceColor(target.color);
    existing.icon = normalizeInstanceIcon(target.icon);
    existing.gatewayHost = gatewayHostUrl(target.url) || existing.gatewayHost || '';
    if (existing.detached) {
      native.post('window.focus', { id: existing.id });
    } else {
      if (!existing.loading) await existing.browser.navigate(target);
      setActiveInstanceTab(existing.id);
    }
    scheduleInstanceUiSection(existing, target.section);
    return { opened: true, tabId: existing.id, focusedExisting: true, detached: !!existing.detached };
  }
  const previousActiveTabId = activeInstanceTabId;
  const id = nextInstanceTabId();
  const browser = new InstanceBrowser(id, target, SMOKE ? smokeCredentials : instanceCredentialsForCliTarget);
  const tab = {
    id,
    key: target.key,
    kind: target.kind,
    title: target.title,
    titleLocked: Boolean(target.title),
    url: target.url,
    containerId: target.containerId || '',
    instanceId: target.instanceId || '',
    color: normalizeInstanceColor(target.color),
    icon: normalizeInstanceIcon(target.icon),
    gatewayHost: gatewayHostUrl(target.url),
    loading: true,
    canReload: false,
    hostAccess: hostAccessStatus('connecting', { message: 'Preparing Launcher Host access…' }),
    hostAccessConfig: null,
    browser
  };

  instanceTabs.set(tab.id, tab);
  attachInstanceTabEvents(tab);
  activeInstanceTabId = tab.id;
  applyActiveInstanceTabBounds();
  sendInstanceTabsEvent();

  try {
    await browser.open(target);
    if (!instanceTabs.has(id) || browser.isDestroyed()) throw createTabTargetError('INSTANCE_NOT_FOUND', 'Instance closed.');
    scheduleInstanceUiSection(tab, target.section);
    if (!SMOKE && instanceTabs.has(id)) void startHostGatewayForTab(tab);
  } catch (error) {
    if (instanceTabs.delete(tab.id)) destroyInstanceTab(tab, 'open_failed');
    if (activeInstanceTabId === tab.id) {
      activeInstanceTabId = instanceTabs.has(previousActiveTabId)
        ? previousActiveTabId
        : firstEmbeddedInstanceTabId();
    }
    applyActiveInstanceTabBounds();
    sendInstanceTabsEvent();
    throw error;
  }

  return { opened: true, tabId: tab.id, focusedExisting: false };
}

function closeInstanceTab(id) {
  const tabId = typeof id === 'string' ? id : '';
  const tab = tabId ? instanceTabs.get(tabId) : null;
  if (!tab) {
    throw createTabTargetError('INSTANCE_NOT_FOUND', 'Instance tab not found.');
  }

  instanceTabs.delete(tabId);
  destroyInstanceTab(tab, 'tab_closed');
  if (activeInstanceTabId === tabId) {
    activeInstanceTabId = firstEmbeddedInstanceTabId();
  }
  applyActiveInstanceTabBounds();
  sendInstanceTabsEvent();
  return getInstanceTabsSnapshot();
}

function reloadInstanceTab(id) {
  const tabId = typeof id === 'string' ? id : '';
  const tab = tabId ? instanceTabs.get(tabId) : null;
  if (!tab) {
    throw createTabTargetError('INSTANCE_NOT_FOUND', 'Instance tab not found.');
  }
  if (!tab.canReload) throw createTabTargetError('UI_UNAVAILABLE', 'The Instance is still loading.');
  tab.browser.reloadIgnoringCache();
  return { reloaded: true, tabId };
}


async function detachInstanceTab(id) {
  const tab = instanceTabs.get(id);
  if (!tab || tab.detaching) throw createTabTargetError('INSTANCE_NOT_FOUND', 'Instance tab not available.');
  if (tab.detached) {
    native.post('window.focus', { id });
    return { detached: true, tabId: id };
  }
  if (!tab.canReload) throw createTabTargetError('UI_UNAVAILABLE', 'The Instance is still loading.');
  // WebView2 can start the header module before NavigationCompleted moves
  // the slot. The header must await this same handoff before accepting input.
  tab.detaching = native.request('instance.detach', { id, title: tab.title });
  try {
    await tab.detaching;
    if (!instanceTabs.has(id)) throw createTabTargetError('INSTANCE_NOT_FOUND', 'Instance tab closed.');
    tab.detached = true;
    tab.detachedContentVisible = true;
    if (activeInstanceTabId === id) activeInstanceTabId = firstEmbeddedInstanceTabId();
    applyDetachedInstanceBounds(tab);
    applyActiveInstanceTabBounds();
    sendInstanceTabsEvent();
    return { detached: true, tabId: id };
  } finally {
    tab.detaching = null;
  }
}

async function reattachInstanceTab(id) {
  const tab = instanceTabs.get(id);
  if (!tab?.detached) throw createTabTargetError('INSTANCE_NOT_FOUND', 'Detached Instance tab not found.');
  if (SMOKE) console.error('[smoke] worker received reattach request');
  await native.request('instance.reattach', { id });
  if (SMOKE) console.error('[smoke] native host confirmed reattachment');
  if (!instanceTabs.has(id)) throw createTabTargetError('INSTANCE_NOT_FOUND', 'Instance tab closed.');
  tab.detached = false;
  tab.detachedContentVisible = true;
  setActiveInstanceTab(id);
  return { detached: false, tabId: id };
}

function shellSingleQuote(value) {
  return `'${String(value || '').replace(/'/g, `'\\''`)}'`;
}

function powerShellSingleQuote(value) {
  return `'${String(value || '').replace(/'/g, `''`)}'`;
}

function powerShellArrayLiteral(values) {
  return `@(${values.map((value) => powerShellSingleQuote(value)).join(', ')})`;
}

function shellCommandArgs(values) {
  return values.map((value) => shellSingleQuote(value)).join(' ');
}

function powerShellCommandArgs(values) {
  return values.map((value) => powerShellSingleQuote(value)).join(' ');
}

function appleScriptString(value) {
  return JSON.stringify(String(value || ''));
}

function existingFilePath(filePath) {
  const candidate = String(filePath || '').trim();
  if (!candidate) return '';
  try {
    return fsSync.existsSync(candidate) ? candidate : '';
  } catch {
    return '';
  }
}

function existingDirectoryPath(dirPath) {
  const candidate = typeof dirPath === 'string' ? dirPath : '';
  if (!candidate) return '';
  try {
    const resolved = path.resolve(candidate);
    return fsSync.statSync(resolved).isDirectory() ? resolved : '';
  } catch {
    return '';
  }
}

async function chooseA0CliWorkingDirectory(ownerWindow) {
  const options = {
    title: 'Open A0 CLI From Folder',
    buttonLabel: 'Open A0 CLI',
    defaultPath: os.homedir(),
    properties: ['openDirectory', 'createDirectory']
  };
  const result = await choose(ownerWindow, options);
  if (result?.canceled) return '';

  const selected = Array.isArray(result?.filePaths) ? result.filePaths[0] : '';
  const directory = existingDirectoryPath(selected);
  if (!directory) {
    const err = new Error('Choose an existing folder before opening the A0 CLI terminal.');
    err.code = 'INVALID_INPUT';
    throw err;
  }
  return directory;
}

function firstPathLine(value) {
  return String(value || '')
    .split(/\r?\n/)
    .map((line) => line.trim())
    .find(Boolean) || '';
}

// The same event loop serves window requests and gateway shutdown. A slow
// login shell or CLI must never hold it up while checking capabilities.
function runCliCommand(command, args, options = {}) {
  return new Promise((resolve) => {
    const child = childProcess.execFile(command, args, {
      encoding: 'utf8', timeout: 5000, killSignal: 'SIGKILL', windowsHide: true,
      ...options
    }, (error, stdout, stderr) => resolve({
      status: error ? (error.code || -1) : 0, stdout, stderr, error
    }));
    child.stdin?.end();
  }).catch(error => ({ status: -1, stdout: '', stderr: '', error }));
}

async function probeA0Cli(cli, args) {
  const binary = existingFilePath(cli);
  if (!binary) return { status: -1, stdout: '', stderr: '' };
  return runCliCommand(binary, args, {
    env: { ...process.env, TERM: 'dumb', NO_COLOR: '1' }
  });
}

async function findCommandOnPath(command) {
  const cmd = String(command || '').trim();
  if (!cmd) return '';
  const found = process.platform === 'win32'
    ? await runCliCommand('where.exe', [cmd])
    : await runCliCommand('sh', ['-lc', `command -v ${shellSingleQuote(cmd)}`]);
  return found.status === 0 ? firstPathLine(found.stdout) : '';
}

async function findA0CliCommandBinary() {
  const binary = process.platform === 'win32' ? 'a0.exe' : 'a0';
  const pathCommand = await findCommandOnPath('a0');

  const home = os.homedir();
  const candidates = process.platform === 'win32'
    ? [
        path.join(home, '.local', 'bin', binary)
      ]
    : [
        path.join(home, '.local', 'bin', binary),
        '/opt/homebrew/bin/a0',
        '/usr/local/bin/a0',
        '/usr/bin/a0'
      ];

  // Only a system command counts as installed. The development checkout
  // can serve a gateway without changing the Install A0 CLI menu action.
  a0CliCommandBinary = pathCommand || candidates.find(existingFilePath) || '';
  return a0CliCommandBinary;
}

function getA0CliStatus() {
  if (SMOKE) return { installed: false, status: 'idle' };
  return {
    installed: !!a0CliCommandBinary,
    installing: a0CliEnsureState === 'checking' || a0CliEnsureState === 'installing',
    command: a0CliCommandBinary ? 'a0' : ''
  };
}

async function findA0CliBinary({ requireGateway = false } = {}) {
  const repoRoot = USING_LOCAL_CONTENT ? LOCAL_REPO_DIR : path.resolve(__dirname, '..');
  const siblingConnector = path.resolve(repoRoot, '..', 'a0-connector');
  const siblingBinary = process.platform === 'win32'
    ? path.join(siblingConnector, '.venv', 'Scripts', 'a0.exe')
    : path.join(siblingConnector, '.venv', 'bin', 'a0');
  const commandBinary = await findA0CliCommandBinary();
  const preferredCandidates = USING_LOCAL_CONTENT
    ? [siblingBinary, commandBinary]
    : [commandBinary, siblingBinary];
  const candidates = process.platform === 'win32'
    ? [
        process.env.A0_CLI_PATH,
        ...preferredCandidates,
        path.join(os.homedir(), '.local', 'bin', 'a0.exe')
      ]
    : [
        process.env.A0_CLI_PATH,
        ...preferredCandidates,
        '/opt/homebrew/bin/a0',
        '/usr/local/bin/a0',
        '/usr/bin/a0'
      ];

  for (const candidate of new Set(candidates)) {
    const existing = existingFilePath(candidate);
    if (existing && (!requireGateway || await a0CliSupportsGateway(existing))) return existing;
  }

  const err = new Error(requireGateway
    ? 'A0 CLI with Launcher gateway support was not found.'
    : 'A0 CLI was not found. Install a0-connector or add the a0 command to PATH.');
  err.code = requireGateway ? 'CLI_UPDATE_REQUIRED' : 'TERMINAL_UNAVAILABLE';
  throw err;
}

async function findCompatibleA0CliBinary() {
  try {
    return await findA0CliBinary({ requireGateway: true });
  } catch {
    return '';
  }
}

async function readA0CliVersion(cli) {
  const { status, stdout, stderr } = await probeA0Cli(cli, ['--version']);
  return status === 0 ? normalizeA0CliVersion(`${stdout}\n${stderr}`) : '';
}

async function fetchLatestA0CliVersion() {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 10000);
  timer.unref?.();
  try {
    const response = await fetch(A0_CLI_RELEASE_API_URL, {
      headers: {
        Accept: 'application/vnd.github+json',
        'User-Agent': 'A0-Launcher'
      },
      signal: controller.signal
    });
    if (!response.ok) throw new Error(`GitHub returned HTTP ${response.status}.`);
    const payload = await response.json();
    return normalizeA0CliVersion(payload?.tag_name);
  } finally {
    clearTimeout(timer);
  }
}

async function publishA0CliStatus() {
  if (!showingApp) return;
  try {
    const state = await dockerManager.getDockerManagerState();
    sendDockerManagerEvent('docker-manager:state', sanitizeDockerManagerState(state));
  } catch {
    // The next normal Docker Manager refresh carries the CLI state.
  }
}

function setA0CliEnsureState(state, binary = '') {
  a0CliEnsureState = state;
  if (binary) a0CliResolvedBinary = binary;
  void publishA0CliStatus();
}

function ensureA0CliInstalled({ force = false } = {}) {
  if (a0CliEnsurePromise) return a0CliEnsurePromise;
  const readyCli = a0CliEnsureState === 'ready' ? existingFilePath(a0CliResolvedBinary) : '';
  if (!force && readyCli) return Promise.resolve(readyCli);

  a0CliEnsurePromise = (async () => {
    setA0CliEnsureState('checking');
    const installedCli = await findA0CliCommandBinary();
    const supportsGateway = !!installedCli && await a0CliSupportsGateway(installedCli);
    const currentVersion = supportsGateway ? await readA0CliVersion(installedCli) : '';
    let latestVersion = '';
    if (installedCli && supportsGateway) {
      try {
        latestVersion = await fetchLatestA0CliVersion();
      } catch (error) {
        console.warn('[a0-cli] update check failed; using the installed compatible CLI', error?.message || error);
      }
    }

    const installRequired = force || shouldInstallA0Cli({
      installed: !!installedCli,
      supportsGateway,
      currentVersion,
      latestVersion
    });
    if (!installRequired) {
      setA0CliEnsureState('ready', installedCli);
      return installedCli;
    }

    setA0CliEnsureState('installing');
    try {
      if (installedCli && supportsGateway) {
        await runA0CliUpdate(installedCli);
      } else {
        await runA0CliInstaller({ fetch });
      }
      const installed = await findA0CliCommandBinary();
      if (!installed || !await a0CliSupportsGateway(installed)) {
        const error = new Error('The installed A0 CLI does not provide Launcher Host access.');
        error.code = 'CLI_INSTALL_FAILED';
        throw error;
      }
      setA0CliEnsureState('ready', installed);
      return installed;
    } catch (error) {
      const compatible = await findCompatibleA0CliBinary();
      if (compatible) {
        console.warn('[a0-cli] install or update failed; keeping the compatible CLI', error?.message || error);
        setA0CliEnsureState('ready', compatible);
        if (force) throw error;
        return compatible;
      }
      setA0CliEnsureState('error');
      throw error;
    }
  })();
  const pending = a0CliEnsurePromise;
  const clearPending = () => {
    if (a0CliEnsurePromise === pending) a0CliEnsurePromise = null;
  };
  pending.then(clearPending, clearPending);
  return pending;
}

async function a0CliLaunchArgs(host, cli) {
  const args = ['--host', host];
  const { status, stdout, stderr } = await probeA0Cli(cli, ['--help']);
  const help = `${stdout}\n${stderr}`;
  if (status === 0 && help.includes('--connect') && help.includes('--no-docker-discovery')) {
    args.push('--no-docker-discovery', '--connect');
  }
  return args;
}

async function findDockerCliBinary() {
  const binary = process.platform === 'win32' ? 'docker.exe' : 'docker';
  const overrides = [
    existingFilePath(process.env.A0_DOCKER_CLI_PATH),
    existingFilePath(process.env.DOCKER_CLI_PATH)
  ].filter(Boolean);
  if (overrides.length) return overrides[0];

  const pathCommand = await findCommandOnPath(binary);
  if (pathCommand) return pathCommand;

  const home = os.homedir();
  const candidates = process.platform === 'win32'
    ? [
        path.join(process.env.ProgramFiles || 'C:\\Program Files', 'Docker', 'Docker', 'resources', 'bin', 'docker.exe'),
        path.join(process.env.ProgramW6432 || 'C:\\Program Files', 'Docker', 'Docker', 'resources', 'bin', 'docker.exe'),
        path.join(process.env.LOCALAPPDATA || path.join(home, 'AppData', 'Local'), 'Docker', 'resources', 'bin', 'docker.exe'),
        'C:\\ProgramData\\DockerDesktop\\version-bin\\docker.exe'
      ]
    : process.platform === 'darwin'
      ? [
          '/opt/homebrew/bin/docker',
          '/usr/local/bin/docker',
          '/usr/bin/docker',
          '/Applications/Docker.app/Contents/Resources/bin/docker',
          path.join(home, 'Applications', 'Docker.app', 'Contents', 'Resources', 'bin', 'docker')
        ]
      : [
          '/usr/bin/docker',
          '/usr/local/bin/docker',
          '/snap/bin/docker'
        ];

  for (const candidate of candidates) {
    const existing = existingFilePath(candidate);
    if (existing) return existing;
  }

  const err = new Error('Docker CLI was not found. Finish Docker Setup, then try again.');
  err.code = 'TERMINAL_UNAVAILABLE';
  throw err;
}

function spawnDetached(command, args, options = {}) {
  const child = childProcess.spawn(command, args, {
    detached: true,
    stdio: 'ignore',
    windowsHide: false,
    ...options
  });
  child.unref();
  return child;
}

function terminalWrapperDir() {
  const dir = path.join(USER_DATA_DIR, 'terminal-wrappers');
  fsSync.mkdirSync(dir, { recursive: true });
  return dir;
}

function writeDockerLoginShellWrapper(dockerCli) {
  const scriptPath = path.join(terminalWrapperDir(), 'docker-login.sh');
  const script = [
    '#!/usr/bin/env bash',
    'set -u',
    'clear 2>/dev/null || true',
    'echo "Agent Zero Docker Login"',
    'echo',
    'echo "Sign in to Docker Hub so Agent Zero image downloads can continue."',
    'echo "When login succeeds, return to Agent Zero and click Retry."',
    'echo',
    `${shellSingleQuote(dockerCli)} login`,
    'code=$?',
    'echo',
    'if [ "$code" -eq 0 ]; then',
    '  echo "Docker login completed."',
    'else',
    '  echo "Docker login exited with code $code."',
    'fi',
    'echo',
    'read -r -p "Press Enter to close this window..." _',
    'exit "$code"',
    ''
  ].join('\n');
  fsSync.writeFileSync(scriptPath, script, { encoding: 'utf8', mode: 0o700 });
  try {
    fsSync.chmodSync(scriptPath, 0o700);
  } catch {
    // Best-effort on platforms that ignore POSIX modes.
  }
  return scriptPath;
}

function writeDockerLoginPowerShellWrapper(dockerCli) {
  const scriptPath = path.join(terminalWrapperDir(), 'docker-login.ps1');
  const script = [
    'Write-Host "Agent Zero Docker Login"',
    'Write-Host ""',
    'Write-Host "Sign in to Docker Hub so Agent Zero image downloads can continue."',
    'Write-Host "When login succeeds, return to Agent Zero and click Retry."',
    'Write-Host ""',
    `& ${powerShellSingleQuote(dockerCli)} login`,
    '$code = $LASTEXITCODE',
    'Write-Host ""',
    'if ($code -eq 0) {',
    '  Write-Host "Docker login completed."',
    '} else {',
    '  Write-Host "Docker login exited with code $code."',
    '}',
    'Write-Host ""',
    'Read-Host "Press Enter to close this window"',
    'exit $code',
    ''
  ].join('\r\n');
  fsSync.writeFileSync(scriptPath, script, { encoding: 'utf8' });
  return scriptPath;
}

async function writeA0CliLaunchShellWrapper(host, cli, workingDirectory) {
  const scriptPath = path.join(terminalWrapperDir(), 'a0-cli-launch.sh');
  const cliArgs = await a0CliLaunchArgs(host, cli);
  const script = [
    '#!/usr/bin/env bash',
    'set -u',
    `cd -- ${shellSingleQuote(workingDirectory)} || exit 1`,
    `export AGENT_ZERO_HOST=${shellSingleQuote(host)}`,
    'export TERM="${TERM:-xterm-256color}"',
    'export COLORTERM="${COLORTERM:-truecolor}"',
    'export LANG="${LANG:-C.UTF-8}"',
    'export LC_CTYPE="${LC_CTYPE:-$LANG}"',
    'export PATH="${HOME:+$HOME/.local/bin:}/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:${PATH:-}"',
    `${shellSingleQuote(cli)} ${shellCommandArgs(cliArgs)}`,
    'code=$?',
    'echo',
    'if [ "$code" -ne 0 ]; then',
    '  echo "A0 CLI exited with code $code."',
    'fi',
    'if [ -n "${SHELL:-}" ] && [ -x "${SHELL:-}" ]; then',
    '  exec "$SHELL" -l',
    'fi',
    'exec /bin/bash -l',
    ''
  ].join('\n');
  fsSync.writeFileSync(scriptPath, script, { encoding: 'utf8', mode: 0o700 });
  try {
    fsSync.chmodSync(scriptPath, 0o700);
  } catch {
    // Best-effort on platforms that ignore POSIX modes.
  }
  return scriptPath;
}

async function writeA0CliLaunchPowerShellWrapper(host, cli, workingDirectory) {
  const scriptPath = path.join(terminalWrapperDir(), 'a0-cli-launch.ps1');
  const cliArgs = await a0CliLaunchArgs(host, cli);
  const script = [
    `$env:AGENT_ZERO_HOST = ${powerShellSingleQuote(host)}`,
    `Set-Location -LiteralPath ${powerShellSingleQuote(workingDirectory)}`,
    `& ${powerShellSingleQuote(cli)} ${powerShellCommandArgs(cliArgs)}`,
    '$code = $LASTEXITCODE',
    'if ($null -eq $code) { $code = 0 }',
    'if ($code -ne 0) {',
    '  Write-Host ""',
    '  Write-Host "A0 CLI exited with code $code."',
    '}',
    ''
  ].join('\r\n');
  fsSync.writeFileSync(scriptPath, script, { encoding: 'utf8' });
  return scriptPath;
}

function a0CliLaunchEnv(host, credentials = null) {
  const env = { ...process.env, AGENT_ZERO_HOST: host };
  const username = typeof credentials?.username === 'string' ? credentials.username.trim() : '';
  const password = typeof credentials?.password === 'string' ? credentials.password : '';
  if (username && password) {
    env.A0_USERNAME = username;
    env.A0_PASSWORD = password;
  }
  return env;
}

function normalizeContainerId(value) {
  const id = String(value || '').trim();
  if (!id || id.length > 128) return '';
  return /^[a-f0-9]+$/i.test(id) ? id : '';
}

function instanceCredentialsForCliTarget(target) {
  return resolveInstanceCredentials(target, dockerManager);
}

async function openA0CliTerminalWindows(host, cli, workingDirectory, credentials = null) {
  const scriptPath = await writeA0CliLaunchPowerShellWrapper(host, cli, workingDirectory);
  const psArgs = ['-NoLogo', '-NoExit', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', scriptPath];
  const env = a0CliLaunchEnv(host, credentials);

  if (await findCommandOnPath('wt.exe')) {
    try {
      spawnDetached('wt.exe', [
        'new-tab',
        '--title',
        'A0 CLI',
        '--startingDirectory',
        workingDirectory,
        'powershell.exe',
        ...psArgs
      ], { env, cwd: workingDirectory });
      return { opened: true, command: 'wt.exe' };
    } catch {
      // Fall through to PowerShell's own console window.
    }
  }

  const launcherScript = [
    `$argumentList = ${powerShellArrayLiteral(psArgs)}`,
    `Start-Process -FilePath 'powershell.exe' -ArgumentList $argumentList -WorkingDirectory ${powerShellSingleQuote(workingDirectory)} -WindowStyle Normal`
  ].join('; ');
  const launched = await runCliCommand('powershell.exe', [
    '-NoLogo',
    '-NoProfile',
    '-ExecutionPolicy',
    'Bypass',
    '-Command',
    launcherScript
  ], {
    timeout: 30000,
    env,
    cwd: workingDirectory
  });
  if (launched.error || launched.status !== 0) {
    const detail = launched.error?.message || launched.stderr?.trim() || `PowerShell exited with code ${launched.status}`;
    const err = new Error(`Could not open the A0 CLI terminal. ${detail}`);
    err.code = 'TERMINAL_UNAVAILABLE';
    throw err;
  }
  return { opened: true, command: 'powershell.exe' };
}

async function openA0CliTerminalMac(host, cli, workingDirectory, credentials = null) {
  const scriptPath = await writeA0CliLaunchShellWrapper(host, cli, workingDirectory);
  const command = `bash ${shellSingleQuote(scriptPath)}`;

  spawnDetached('osascript', [
    '-e',
    `tell application "Terminal" to do script ${appleScriptString(command)}`,
    '-e',
    'tell application "Terminal" to activate'
  ], {
    env: a0CliLaunchEnv(host, credentials),
    cwd: workingDirectory
  });
  return { opened: true, command: 'Terminal.app' };
}

async function openA0CliTerminalLinux(host, cli, workingDirectory, credentials = null) {
  const scriptPath = await writeA0CliLaunchShellWrapper(host, cli, workingDirectory);
  const env = a0CliLaunchEnv(host, credentials);
  const candidates = [
    ['gnome-terminal', ['--', 'bash', scriptPath]],
    ['konsole', ['-e', 'bash', scriptPath]],
    ['xfce4-terminal', ['--working-directory', workingDirectory, '-e', `bash ${shellSingleQuote(scriptPath)}`]],
    ['x-terminal-emulator', ['-e', 'bash', scriptPath]],
    ['xterm', ['-e', 'bash', scriptPath]]
  ];

  let lastError = null;
  for (const [cmd, args] of candidates) {
    try {
      const found = await findCommandOnPath(cmd);
      if (!found) continue;
      spawnDetached(cmd, args, {
        env,
        cwd: workingDirectory
      });
      return { opened: true, command: cmd };
    } catch (error) {
      lastError = error;
    }
  }

  const err = new Error(lastError?.message || 'No terminal emulator was found.');
  err.code = 'TERMINAL_UNAVAILABLE';
  throw err;
}

async function openDockerLoginTerminalWindows(dockerCli) {
  const scriptPath = writeDockerLoginPowerShellWrapper(dockerCli);
  const psArgs = ['-NoLogo', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', scriptPath];

  if (await findCommandOnPath('wt.exe')) {
    try {
      spawnDetached('wt.exe', ['new-tab', '--title', 'Docker Login', 'powershell.exe', ...psArgs], { env: process.env });
      return { opened: true, command: 'wt.exe' };
    } catch {
      // Fall through to PowerShell's own console window.
    }
  }

  const launcherScript = [
    `$argumentList = ${powerShellArrayLiteral(psArgs)}`,
    "Start-Process -FilePath 'powershell.exe' -ArgumentList $argumentList -WindowStyle Normal"
  ].join('; ');
  const launched = await runCliCommand('powershell.exe', [
    '-NoLogo',
    '-NoProfile',
    '-ExecutionPolicy',
    'Bypass',
    '-Command',
    launcherScript
  ], {
    timeout: 30000
  });
  if (launched.error || launched.status !== 0) {
    const detail = launched.error?.message || launched.stderr?.trim() || `PowerShell exited with code ${launched.status}`;
    const err = new Error(`Could not open the Docker login terminal. ${detail}`);
    err.code = 'TERMINAL_UNAVAILABLE';
    throw err;
  }
  return { opened: true, command: 'powershell.exe' };
}

function openDockerLoginTerminalMac(dockerCli) {
  const scriptPath = writeDockerLoginShellWrapper(dockerCli);
  const command = `bash ${shellSingleQuote(scriptPath)}`;

  spawnDetached('osascript', [
    '-e',
    `tell application "Terminal" to do script ${appleScriptString(command)}`,
    '-e',
    'tell application "Terminal" to activate'
  ], {
    env: process.env
  });
  return { opened: true, command: 'Terminal.app' };
}

async function openDockerLoginTerminalLinux(dockerCli) {
  const scriptPath = writeDockerLoginShellWrapper(dockerCli);
  const command = `bash ${shellSingleQuote(scriptPath)}`;
  const candidates = [
    ['gnome-terminal', ['--', 'bash', '-lc', command]],
    ['x-terminal-emulator', ['-e', 'bash', '-lc', command]],
    ['konsole', ['-e', 'bash', '-lc', command]],
    ['xfce4-terminal', ['-e', `bash -lc ${shellSingleQuote(command)}`]],
    ['xterm', ['-e', 'bash', '-lc', command]]
  ];

  let lastError = null;
  for (const [cmd, args] of candidates) {
    try {
      const found = await findCommandOnPath(cmd);
      if (!found) continue;
      spawnDetached(cmd, args, { env: process.env });
      return { opened: true, command: cmd };
    } catch (error) {
      lastError = error;
    }
  }

  const err = new Error(lastError?.message || 'No terminal emulator was found.');
  err.code = 'TERMINAL_UNAVAILABLE';
  throw err;
}

async function openDockerLoginTerminal() {
  const dockerCli = await findDockerCliBinary();
  if (process.platform === 'win32') return openDockerLoginTerminalWindows(dockerCli);
  if (process.platform === 'darwin') return openDockerLoginTerminalMac(dockerCli);
  if (process.platform === 'linux') return openDockerLoginTerminalLinux(dockerCli);

  const err = new Error('Opening the Docker login terminal is not available on this system.');
  err.code = 'TERMINAL_UNAVAILABLE';
  throw err;
}

async function resolveA0CliTerminalTarget(host, options = {}) {
  const request = isPlainObject(options) ? options : {};
  const kind = typeof request.kind === 'string' ? request.kind.trim() : '';
  if (kind === 'remote') {
    const instanceId = typeof request.instanceId === 'string' ? request.instanceId.trim() : '';
    const remote = await dockerManager.getRemoteInstance(instanceId);
    const url = normalizeHttpUrl(remote?.url);
    if (!url || !isAllowedRemoteInstanceUrl(url)) {
      throw createTabTargetError('INVALID_REMOTE_INSTANCE', 'Invalid remote instance');
    }
    return {
      kind: 'remote',
      instanceId: typeof remote?.id === 'string' && remote.id ? remote.id : instanceId,
      containerId: '',
      url
    };
  }

  const h = String(host || '').trim();
  if (!isAllowedLocalUrl(h)) {
    const err = new Error('Start an instance before opening the A0 CLI terminal.');
    err.code = 'UI_UNAVAILABLE';
    throw err;
  }
  return {
    kind: 'local',
    instanceId: '',
    containerId: normalizeContainerId(request.containerId),
    url: h
  };
}

async function openA0CliTerminal(host, ownerWindow, options = {}) {
  const target = await resolveA0CliTerminalTarget(host, options);
  const cli = await findA0CliCommandBinary() || await ensureA0CliInstalled();
  const credentials = await instanceCredentialsForCliTarget(target);
  const workingDirectory = await chooseA0CliWorkingDirectory(ownerWindow);
  if (!workingDirectory) return { opened: false, canceled: true };

  if (process.platform === 'win32') return openA0CliTerminalWindows(target.url, cli, workingDirectory, credentials);
  if (process.platform === 'darwin') return openA0CliTerminalMac(target.url, cli, workingDirectory, credentials);
  if (process.platform === 'linux') return openA0CliTerminalLinux(target.url, cli, workingDirectory, credentials);

  const err = new Error('Opening the A0 CLI terminal is not available on this system.');
  err.code = 'TERMINAL_UNAVAILABLE';
  throw err;
}

function getDockerDesktopInstallerConfig() {
  if (process.platform === 'win32') {
    const nativeArch = process.env.PROCESSOR_ARCHITEW6432 || process.env.PROCESSOR_ARCHITECTURE || '';
    const arch = process.arch === 'arm64' || /^arm64$/i.test(nativeArch) ? 'arm64' : 'amd64';
    return {
      url: 'https://desktop.docker.com/win/main/' + arch + '/Docker%20Desktop%20Installer.exe',
      fileName: 'Docker-Desktop-Installer.exe'
    };
  }
  if (process.platform === 'darwin') {
    const isArm = process.arch === 'arm64';
    return {
      url: isArm
        ? 'https://desktop.docker.com/mac/main/arm64/Docker.dmg'
        : 'https://desktop.docker.com/mac/main/amd64/Docker.dmg',
      fileName: 'Docker.dmg'
    };
  }
  return null;
}

async function installDockerDesktop() {
  const cfg = getDockerDesktopInstallerConfig();
  if (!cfg) {
    await openExternal('https://docs.docker.com/engine/install/');
    return { started: true, openedDocs: true };
  }

  const response = await fetch(cfg.url, {
    headers: {
      'Accept': 'application/octet-stream',
      'User-Agent': 'A0-Launcher'
    }
  });
  if (!response.ok) {
    throw new Error(`Docker download failed: ${response.status} ${response.statusText}`);
  }

  const buffer = Buffer.from(await response.arrayBuffer());
  const targetPath = path.join(DOWNLOADS, cfg.fileName);
  await fs.writeFile(targetPath, buffer);

  if (process.platform === 'darwin') {
    await native.request('openPath', { path: targetPath });
    return { started: true, installerPath: targetPath, installerType: 'dmg' };
  }

  await native.request('openPath', { path: targetPath });
  return { started: true, installerPath: targetPath, installerType: 'exe' };
}

async function openHostFolder(folderPath) {
  const targetPath = typeof folderPath === 'string' ? folderPath.trim() : '';
  if (!targetPath) {
    return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Storage folder is not available.' });
  }
  try {
    const stat = await fs.stat(targetPath);
    if (!stat.isDirectory()) {
      return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Storage folder is not a directory.' });
    }
    await native.request('openPath', { path: targetPath });
    return { opened: true };
  } catch (error) {
    if (error?.code === 'ENOENT') {
      return dockerManager.toErrorResponse({ code: 'WORKSPACE_FOLDER_NOT_FOUND', message: 'Storage folder was not found.' });
    }
    return dockerManager.toErrorResponse(error);
  }
}

async function chooseDeveloperProject(ownerWindow, ownerId, mode) {
  const openFile = mode === 'file';
  const options = {
    title: openFile ? 'Open Docker Project File' : 'Open Docker Project',
    buttonLabel: openFile ? 'Open File' : 'Open Project',
    defaultPath: os.homedir(),
    properties: openFile ? ['openFile'] : ['openDirectory', 'createDirectory']
  };
  const result = await choose(ownerWindow, options);
  if (result?.canceled) return { canceled: true };
  const selected = Array.isArray(result?.filePaths) ? result.filePaths[0] : '';
  if (!selected) return { canceled: true };
  const root = openFile ? path.dirname(selected) : selected;
  return developerProjects.loadDeveloperProject(ownerId, root, openFile ? selected : '');
}

async function exportDeveloperFile(ownerWindow, fileName, content) {
  const suggestedName = developerProjects.developerFileKind(fileName) ? fileName : 'compose.yaml';
  const options = {
    title: 'Export Docker Project File',
    buttonLabel: 'Export',
    defaultPath: path.join(DOWNLOADS, suggestedName),
    properties: ['createDirectory', 'showOverwriteConfirmation']
  };
  const result = await choose(ownerWindow, options, true);
  if (result?.canceled || !result?.filePath) return { canceled: true };
  return developerProjects.writeDeveloperExport(result.filePath, content);
}

function backupDateStamp() {
  return new Date().toISOString().slice(0, 10);
}

function ensureZipExtension(filePath) {
  const value = typeof filePath === 'string' ? filePath.trim() : '';
  if (!value) return '';
  return value.toLowerCase().endsWith('.zip') ? value : `${value}.zip`;
}

async function chooseBackupSavePath(ownerWindow) {
  const options = {
    title: 'Backup Instance /a0/usr',
    buttonLabel: 'Backup',
    defaultPath: path.join(DOWNLOADS, `agent-zero-backup-${backupDateStamp()}.zip`),
    filters: [{ name: 'Agent Zero backup', extensions: ['zip'] }],
    properties: ['createDirectory', 'showOverwriteConfirmation']
  };
  const result = await choose(ownerWindow, options, true);
  if (result?.canceled) return '';
  return ensureZipExtension(result?.filePath || '');
}

async function chooseBackupRestorePath(ownerWindow) {
  const options = {
    title: 'Restore Instance /a0/usr',
    buttonLabel: 'Restore',
    defaultPath: DOWNLOADS,
    filters: [{ name: 'Agent Zero backup', extensions: ['zip'] }],
    properties: ['openFile']
  };
  const result = await choose(ownerWindow, options);
  if (result?.canceled) return '';
  const selected = Array.isArray(result?.filePaths) ? result.filePaths[0] : '';
  return existingFilePath(selected);
}

function sanitizeDockerManagerState(state) {
  const versionsIn = Array.isArray(state?.versions) ? state.versions : [];
  const containersIn = Array.isArray(state?.containers) ? state.containers : [];
  const retainedIn = Array.isArray(state?.retainedInstances) ? state.retainedInstances : [];
  const remoteIn = Array.isArray(state?.remoteInstances) ? state.remoteInstances : [];
  const backgroundIn = Array.isArray(state?.backgroundOperations) ? state.backgroundOperations : [];
  const policyIn = isPlainObject(state?.retentionPolicy) ? state.retentionPolicy : {};
  const portsIn = isPlainObject(state?.portPreferences) ? state.portPreferences : {};
  const storagePrefsIn = isPlainObject(state?.storagePreferences) ? state.storagePreferences : {};
  const defaultsIn = isPlainObject(state?.instanceDefaults) ? state.instanceDefaults : {};
  const hostAccessIn = normalizeHostAccessSettings(state?.hostAccess);
  const a0TagIn = normalizeA0TagConfig(state?.a0Tag);

  const allowedCategory = new Set(['official_release', 'local_build']);
  const allowedAvailability = new Set(['available', 'installed', 'update_available', 'installing', 'error']);
  const allowedInstallability = new Set(['unknown', 'installable', 'not_yet_available']);
  const allowedRemoteHealthStatuses = new Set(['checking', 'online', 'offline']);
  const cleanMatchedReleaseTag = (value) => {
    const tag = typeof value === 'string' ? value.trim() : '';
    return dockerManager.isSemverReleaseTag(tag) ? tag : '';
  };
  const cleanRuntimeText = (value, maxLength) => typeof value === 'string'
    ? value.trim().replace(/[\0-\x1F\x7F]/g, '').slice(0, maxLength)
    : '';
  const copyRuntimeIdentity = (out, source) => {
    const runtimeTag = cleanMatchedReleaseTag(source?.runtimeTag);
    if (runtimeTag) out.runtimeTag = runtimeTag;
    const runtimeVersion = cleanRuntimeText(source?.runtimeVersion, 80);
    if (runtimeVersion) out.runtimeVersion = runtimeVersion;
    const runtimeBranch = cleanRuntimeText(source?.runtimeBranch, 120);
    if (runtimeBranch) out.runtimeBranch = runtimeBranch;
    const runtimeCommit = cleanRuntimeText(source?.runtimeCommit, 64).toLowerCase();
    if (/^[0-9a-f]{7,64}$/.test(runtimeCommit)) out.runtimeCommit = runtimeCommit;
    const runtimeShortCommit = cleanRuntimeText(source?.runtimeShortCommit, 12).toLowerCase();
    if (/^[0-9a-f]{7,12}$/.test(runtimeShortCommit)) out.runtimeShortCommit = runtimeShortCommit;
    if (!isPlainObject(source?.runtimeSource)) return;
    const runtimeSource = {};
    if (source.runtimeSource.type === 'health') runtimeSource.type = 'health';
    const tag = cleanMatchedReleaseTag(source.runtimeSource.tag);
    if (tag) runtimeSource.tag = tag;
    const version = cleanRuntimeText(source.runtimeSource.version, 80);
    if (version) runtimeSource.version = version;
    const describe = cleanRuntimeText(source.runtimeSource.describe, 160);
    if (describe) runtimeSource.describe = describe;
    const branch = cleanRuntimeText(source.runtimeSource.branch, 120);
    if (branch) runtimeSource.branch = branch;
    const commit = cleanRuntimeText(source.runtimeSource.commit, 64).toLowerCase();
    if (/^[0-9a-f]{7,64}$/.test(commit)) runtimeSource.commit = commit;
    const shortCommit = cleanRuntimeText(source.runtimeSource.shortCommit, 12).toLowerCase();
    if (/^[0-9a-f]{7,12}$/.test(shortCommit)) runtimeSource.shortCommit = shortCommit;
    if (Object.keys(runtimeSource).length) out.runtimeSource = runtimeSource;
  };

  const versions = [];
  for (const v of versionsIn) {
    if (!isPlainObject(v)) continue;
    const id = typeof v.id === 'string' ? v.id : '';
    const displayVersion = typeof v.displayVersion === 'string' ? v.displayVersion : '';
    const category = typeof v.category === 'string' ? v.category : '';
    const availability = typeof v.availability === 'string' ? v.availability : '';
    const isActive = typeof v.isActive === 'boolean' ? v.isActive : false;

    if (!id || !displayVersion) continue;
    if (!allowedCategory.has(category)) continue;
    if (!allowedAvailability.has(availability)) continue;

    const out = {
      id,
      displayVersion,
      category,
      availability,
      isActive
    };

    if (Array.isArray(v.channelBadges) && v.channelBadges.every((x) => typeof x === 'string')) {
      out.channelBadges = v.channelBadges;
    }

    if (v.installability === null) {
      out.installability = null;
    } else if (typeof v.installability === 'string' && allowedInstallability.has(v.installability)) {
      out.installability = v.installability;
    }

    if (v.matchHint === null) {
      out.matchHint = null;
    } else if (typeof v.matchHint === 'string') {
      out.matchHint = v.matchHint;
    }

    if (v.digestHint === null) {
      out.digestHint = null;
    } else if (typeof v.digestHint === 'string') {
      out.digestHint = v.digestHint;
    }

    {
      const matchedReleaseTag = cleanMatchedReleaseTag(v.matchedReleaseTag);
      if (matchedReleaseTag) out.matchedReleaseTag = matchedReleaseTag;
    }

    {
      const publishedReleaseTag = cleanMatchedReleaseTag(v.publishedReleaseTag);
      if (publishedReleaseTag) out.publishedReleaseTag = publishedReleaseTag;
    }

    if (typeof v.differsFromPublished === 'boolean') {
      out.differsFromPublished = v.differsFromPublished;
    }

    if (v.activeState === null) {
      out.activeState = null;
    } else if (typeof v.activeState === 'string') {
      out.activeState = v.activeState;
    }

    if (v.publishedAt === null) {
      out.publishedAt = null;
    } else if (typeof v.publishedAt === 'string') {
      out.publishedAt = v.publishedAt;
    }

    if (v.updatedAt === null) {
      out.updatedAt = null;
    } else if (typeof v.updatedAt === 'string') {
      out.updatedAt = v.updatedAt;
    }

    if (v.sizeBytes === null) {
      out.sizeBytes = null;
    } else if (Number.isFinite(Number(v.sizeBytes))) {
      out.sizeBytes = Number(v.sizeBytes);
    }

    versions.push(out);
  }

  const retainedInstances = [];
  for (const r of retainedIn) {
    if (!isPlainObject(r)) continue;
    const containerId = typeof r.containerId === 'string' ? r.containerId : '';
    const containerName = typeof r.containerName === 'string' ? r.containerName : '';
    const versionTag = typeof r.versionTag === 'string' ? r.versionTag : '';
    const retainedAt = typeof r.retainedAt === 'string' ? r.retainedAt : '';
    if (!containerId || !containerName || !versionTag || !retainedAt) continue;
    const out = { containerId, containerName, versionTag, retainedAt };
    if (Number.isFinite(Number(r.createdAt))) out.createdAt = Number(r.createdAt);
    if (Number.isFinite(Number(r.sizeBytes))) out.sizeBytes = Number(r.sizeBytes);
    retainedInstances.push(out);
  }

  const containers = [];
  for (const c of containersIn) {
    if (!isPlainObject(c)) continue;
    const containerId = typeof c.containerId === 'string' ? c.containerId : '';
    const containerName = typeof c.containerName === 'string' ? c.containerName : '';
    if (!containerId || !containerName) continue;
    const out = { containerId, containerName };
    if (typeof c.instanceName === 'string' || c.instanceName === null) out.instanceName = c.instanceName || null;
    {
      const instanceColor = normalizeInstanceColor(c.instanceColor);
      if (instanceColor) out.instanceColor = instanceColor;
    }
    {
      const instanceIcon = normalizeInstanceIcon(c.instanceIcon);
      if (instanceIcon) out.instanceIcon = instanceIcon;
    }
    if (typeof c.imageRef === 'string') out.imageRef = c.imageRef;
    if (typeof c.isBackendImage === 'boolean') out.isBackendImage = c.isBackendImage;
    if (typeof c.tag === 'string') out.tag = c.tag;
    if (typeof c.versionTag === 'string') out.versionTag = c.versionTag;
    {
      const matchedReleaseTag = cleanMatchedReleaseTag(c.matchedReleaseTag);
      if (matchedReleaseTag) out.matchedReleaseTag = matchedReleaseTag;
    }
    copyRuntimeIdentity(out, c);
    if (typeof c.state === 'string' || c.state === null) out.state = c.state || null;
    if (typeof c.status === 'string' || c.status === null) out.status = c.status || null;
    if (Number.isFinite(Number(c.createdAt))) out.createdAt = Number(c.createdAt);
    if (typeof c.uiUrl === 'string' && isAllowedHttpUrl(c.uiUrl)) out.uiUrl = c.uiUrl;
    if (isPlainObject(c.labels)) {
      const labels = {};
      for (const [key, value] of Object.entries(c.labels)) {
        if (typeof key === 'string' && typeof value === 'string') labels[key] = value;
      }
      out.labels = labels;
    }
    if (Array.isArray(c.ports)) {
      out.ports = c.ports.map((p) => ({
        privatePort: Number.isFinite(Number(p?.privatePort)) ? Number(p.privatePort) : null,
        publicPort: Number.isFinite(Number(p?.publicPort)) ? Number(p.publicPort) : null,
        type: typeof p?.type === 'string' ? p.type : null,
        ip: typeof p?.ip === 'string' ? p.ip : null
      }));
    }
    if (isPlainObject(c.workspaceStorage)) {
      const storage = {};
      const allowedModes = new Set(['host_directory', 'named_volume', 'custom_mount', 'legacy_ephemeral', 'ephemeral']);
      if (typeof c.workspaceStorage.mode === 'string' && allowedModes.has(c.workspaceStorage.mode)) {
        storage.mode = c.workspaceStorage.mode;
      }
      if (typeof c.workspaceStorage.target === 'string') storage.target = c.workspaceStorage.target;
      if (typeof c.workspaceStorage.hostPath === 'string') storage.hostPath = c.workspaceStorage.hostPath;
      if (typeof c.workspaceStorage.volumeName === 'string') storage.volumeName = c.workspaceStorage.volumeName;
      if (typeof c.workspaceStorage.persistent === 'boolean') storage.persistent = c.workspaceStorage.persistent;
      if (typeof c.workspaceStorage.legacy === 'boolean') storage.legacy = c.workspaceStorage.legacy;
      if (typeof c.workspaceStorage.migrationAvailable === 'boolean') {
        storage.migrationAvailable = c.workspaceStorage.migrationAvailable;
      }
      if (Object.keys(storage).length) out.workspaceStorage = storage;
    }
    if (isPlainObject(c.launcherCredentials) && c.launcherCredentials.saved === true) {
      out.launcherCredentials = {
        saved: true,
        ...(c.launcherCredentials.needsReentry === true
          ? { needsReentry: true }
          : { username: typeof c.launcherCredentials.username === 'string' ? c.launcherCredentials.username : '' }),
        updatedAt: typeof c.launcherCredentials.updatedAt === 'string' ? c.launcherCredentials.updatedAt : ''
      };
    }
    containers.push(out);
  }

  const keepCount = Number.isFinite(Number(policyIn.keepCount)) ? Number(policyIn.keepCount) : 1;
  const retentionPolicy = { keepCount: Math.max(0, Math.min(20, Math.floor(keepCount))) };

  const normalizePreferenceText = (value, maxLength) => String(value || '')
    .trim()
    .replace(/[^\x20-\x7E]/g, '')
    .slice(0, maxLength);
  const defaultProviders = {
    Main: 'openrouter',
    Utility: 'openrouter',
    Embedding: 'huggingface'
  };
  const sourceModels = isPlainObject(defaultsIn.models) ? defaultsIn.models : {};
  const instanceDefaults = { models: {} };
  for (const id of ['Main', 'Utility', 'Embedding']) {
    const source = isPlainObject(sourceModels[id]) ? sourceModels[id] : {};
    instanceDefaults.models[id] = {
      provider: normalizePreferenceText(source.provider, 96) || defaultProviders[id],
      model: normalizePreferenceText(source.model, 256),
      apiKey: normalizePreferenceText(source.apiKey, 4096)
    };
  }

  const remoteInstances = [];
  for (const r of remoteIn) {
    if (!isPlainObject(r)) continue;
    const id = typeof r.id === 'string' ? r.id : '';
    const name = typeof r.name === 'string' ? r.name : '';
    const url = typeof r.url === 'string' ? r.url : '';
    if (!id || !name || !isAllowedHttpUrl(url)) continue;
    const out = { id, name, url };
    const color = normalizeInstanceColor(r.color);
    if (color) out.color = color;
    const icon = normalizeInstanceIcon(r.icon);
    if (icon) out.icon = icon;
    if (r.allowUntrustedCertificate === true) out.allowUntrustedCertificate = true;
    if (typeof r.createdAt === 'string') out.createdAt = r.createdAt;
    if (typeof r.updatedAt === 'string') out.updatedAt = r.updatedAt;
    if (isPlainObject(r.launcherCredentials) && r.launcherCredentials.saved === true) {
      out.launcherCredentials = {
        saved: true,
        ...(r.launcherCredentials.needsReentry === true
          ? { needsReentry: true }
          : { username: typeof r.launcherCredentials.username === 'string' ? r.launcherCredentials.username : '' }),
        updatedAt: typeof r.launcherCredentials.updatedAt === 'string' ? r.launcherCredentials.updatedAt : ''
      };
    }
    if (isPlainObject(r.health)) {
      const status = typeof r.health.status === 'string' ? r.health.status : '';
      if (allowedRemoteHealthStatuses.has(status)) {
        out.health = { status };
        if (typeof r.health.checkedAt === 'string') out.health.checkedAt = r.health.checkedAt;
        if (typeof r.health.error === 'string' && r.health.error) {
          out.health.error = r.health.error.slice(0, 160);
        }
      }
    }
    copyRuntimeIdentity(out, r);
    remoteInstances.push(out);
  }

  const backgroundOperations = [];
  const allowedBackgroundTypes = new Set(['start', 'stop', 'restart', 'delete_instance']);
  const allowedBackgroundStatuses = new Set(['queued', 'running', 'failed', 'completed']);
  for (const op of backgroundIn) {
    if (!isPlainObject(op)) continue;
    const opId = typeof op.opId === 'string' ? op.opId : '';
    const type = typeof op.type === 'string' && allowedBackgroundTypes.has(op.type) ? op.type : '';
    const status = typeof op.status === 'string' && allowedBackgroundStatuses.has(op.status) ? op.status : '';
    const containerId = typeof op.containerId === 'string' ? op.containerId : '';
    if (!opId || !type || !status || !containerId) continue;
    const out = { opId, type, status, containerId };
    if (typeof op.message === 'string') out.message = op.message;
    if (typeof op.error === 'string' || op.error === null) out.error = op.error || null;
    if (typeof op.errorCode === 'string' || op.errorCode === null) out.errorCode = op.errorCode || null;
    if (typeof op.uiReady === 'boolean') out.uiReady = op.uiReady;
    if (typeof op.queuedAt === 'string') out.queuedAt = op.queuedAt;
    if (typeof op.startedAt === 'string' || op.startedAt === null) out.startedAt = op.startedAt || null;
    if (typeof op.finishedAt === 'string' || op.finishedAt === null) out.finishedAt = op.finishedAt || null;
    backgroundOperations.push(out);
  }

  const outState = {
    onboarding: ['new', 'local', 'complete'].includes(state?.onboarding) ? state.onboarding : null,
    versions,
    containers,
    retainedInstances,
    remoteInstances,
    backgroundOperations,
    retentionPolicy,
    cli: getA0CliStatus(),
    instanceDefaults,
    a0Tag: publicA0TagState(a0TagIn),
    hostAccess: {
      version: 1,
      onboardingComplete: hostAccessIn.onboardingComplete,
      defaults: hostAccessIn.defaults,
      instances: hostAccessIn.instances
    }
  };

  {
    const normalizePort = (value, fallback) => {
      const n = Number(value);
      if (!Number.isFinite(n)) return fallback;
      const p = Math.floor(n);
      if (p <= 0 || p > 65535) return fallback;
      return p;
    };

    const prefs = {
      ui: normalizePort(portsIn.ui, 8880),
      ssh: normalizePort(portsIn.ssh, 55022)
    };
    if (prefs.ui !== prefs.ssh) {
      outState.portPreferences = prefs;
    }
  }

  {
    const mode = storagePrefsIn.mode === 'named_volume' ? 'named_volume' : 'host_directory';
    const hostPathMode = storagePrefsIn.hostPathMode === 'exact' ? 'exact' : 'per_instance';
    const cleanText = (value, fallback, maxLength = 512) => {
      const text = String(value || '')
        .trim()
        .replace(/[^\x20-\x7E]/g, '')
        .slice(0, maxLength);
      return text || fallback;
    };
    outState.storagePreferences = {
      mode,
      hostRoot: cleanText(storagePrefsIn.hostRoot, '~/agent-zero'),
      hostPathMode,
      volumePrefix: cleanText(storagePrefsIn.volumePrefix, 'a0-launcher', 120)
    };
  }

  if (typeof state?.lastSyncedAt === 'string') outState.lastSyncedAt = state.lastSyncedAt;
  if (typeof state?.offline === 'boolean') outState.offline = state.offline;
  if (state?.uiUrl === null) outState.uiUrl = null;
  if (typeof state?.uiUrl === 'string') outState.uiUrl = state.uiUrl;
  if (isPlainObject(state?.storage)) {
    const s = state.storage;
    const normalizeNullableInt = (value) => {
      if (value === null) return null;
      const n = Number(value);
      if (!Number.isFinite(n)) return null;
      return Math.max(0, Math.floor(n));
    };

    const storage = {};

    if (s.dockerRootDir === null) {
      storage.dockerRootDir = null;
    } else if (typeof s.dockerRootDir === 'string') {
      storage.dockerRootDir = s.dockerRootDir;
    }

    if ('freeBytes' in s) storage.freeBytes = normalizeNullableInt(s.freeBytes);
    if ('usedBytes' in s) storage.usedBytes = normalizeNullableInt(s.usedBytes);
    if ('estimateAfterUpdateBytes' in s) storage.estimateAfterUpdateBytes = normalizeNullableInt(s.estimateAfterUpdateBytes);

    outState.storage = storage;
  }

  if (isPlainObject(state?.runtime)) {
    const r = state.runtime;
    const allowedRuntimeStates = new Set(['ready', 'engine_stopped', 'needs_relogin', 'needs_group_membership', 'not_provisioned', 'manual_install', 'unsupported']);
    const allowedRuntimeActions = new Set(['', 'install', 'start', 'manual', 'refresh']);
    const runtimeState = typeof r.state === 'string' && allowedRuntimeStates.has(r.state) ? r.state : 'unsupported';
    const runtime = {
      platform: typeof r.platform === 'string' ? r.platform : process.platform,
      state: runtimeState,
      detail: typeof r.detail === 'string' ? r.detail : '',
      canProvision: !!r.canProvision,
      action: typeof r.action === 'string' && allowedRuntimeActions.has(r.action) ? r.action : ''
    };
    if (typeof r.mode === 'string') runtime.mode = r.mode;
    if (typeof r.distro === 'string') runtime.distro = r.distro;
    if (typeof r.requiresAdmin === 'boolean') runtime.requiresAdmin = r.requiresAdmin;
    if (typeof r.requiresRestart === 'boolean') runtime.requiresRestart = r.requiresRestart;
    if (typeof r.setupActionLabel === 'string') runtime.setupActionLabel = r.setupActionLabel;
    if (typeof r.dockerFlavor === 'string' || r.dockerFlavor === null) runtime.dockerFlavor = r.dockerFlavor;
    if (typeof r.dockerHost === 'string' || r.dockerHost === null) runtime.dockerHost = r.dockerHost;
    if (typeof r.packageManager === 'string') runtime.packageManager = r.packageManager;
    if (Array.isArray(r.manualPackages) && r.manualPackages.every((item) => typeof item === 'string')) {
      runtime.manualPackages = r.manualPackages;
    }
    if (typeof r.manualCommand === 'string') runtime.manualCommand = r.manualCommand;
    if (typeof r.manualUrl === 'string' && /^https?:\/\//i.test(r.manualUrl)) runtime.manualUrl = r.manualUrl;
    if (typeof r.selectedRuntimeEndpointId === 'string' && /^[A-Za-z0-9_.:-]{1,160}$/.test(r.selectedRuntimeEndpointId)) {
      runtime.selectedRuntimeEndpointId = r.selectedRuntimeEndpointId;
    }
    if (Array.isArray(r.runtimeCandidates)) {
      runtime.runtimeCandidates = r.runtimeCandidates.slice(0, 32).flatMap((candidate) => {
        if (!isPlainObject(candidate)) return [];
        const id = typeof candidate.id === 'string' && /^[A-Za-z0-9_.:-]{1,160}$/.test(candidate.id) ? candidate.id : '';
        const label = typeof candidate.label === 'string' ? candidate.label.trim().slice(0, 120) : '';
        const provider = typeof candidate.provider === 'string' ? candidate.provider.trim().slice(0, 64) : '';
        if (!id || !label || !provider) return [];
        const out = {
          id,
          label,
          provider,
          source: typeof candidate.source === 'string' ? candidate.source.trim().slice(0, 64) : '',
          available: candidate.available === true,
          isSelected: candidate.isSelected === true,
          daemonId: typeof candidate.daemonId === 'string' ? candidate.daemonId.trim().slice(0, 128) || null : null
        };
        if (provider === 'docker_desktop' && out.available === false && candidate.startable === true && candidate.state === 'engine_stopped') {
          out.startable = true;
          out.state = 'engine_stopped';
        }
        return [out];
      });
    }
    outState.runtime = runtime;
  }

  return outState;
}

function sanitizeContainerLogsResult(result) {
  if (!isPlainObject(result)) return { lines: [] };
  const out = {
    containerId: typeof result.containerId === 'string' ? result.containerId : '',
    containerName: typeof result.containerName === 'string' ? result.containerName : '',
    instanceName: typeof result.instanceName === 'string' ? result.instanceName : '',
    fetchedAt: typeof result.fetchedAt === 'string' ? result.fetchedAt : '',
    maxLines: Number.isFinite(Number(result.maxLines)) ? Math.max(0, Math.floor(Number(result.maxLines))) : 0,
    aborted: result.aborted === true,
    lines: []
  };

  for (const evt of Array.isArray(result.lines) ? result.lines : []) {
    if (!isPlainObject(evt)) continue;
    const stream = evt.stream === 'stderr' ? 'stderr' : 'stdout';
    const line = typeof evt.line === 'string' ? evt.line.slice(0, 12_000) : '';
    out.lines.push({
      stream,
      line,
      partial: evt.partial === true
    });
  }

  return out;
}

function sanitizeDockerManagerProgress(progress) {
  if (!isPlainObject(progress)) return null;
  const out = {};
  const hasNumericValue = (value) => value !== null && value !== undefined && value !== '' && Number.isFinite(Number(value));

  if (typeof progress.opId === 'string') out.opId = progress.opId;
  if (typeof progress.type === 'string') out.type = progress.type;
  if (typeof progress.status === 'string') out.status = progress.status;
  if (progress.presentation === 'toast') out.presentation = 'toast';
  if (typeof progress.startedAt === 'string') out.startedAt = progress.startedAt;
  if (typeof progress.progressStartedAt === 'string') out.progressStartedAt = progress.progressStartedAt;
  if (hasNumericValue(progress.progressStartValue)) out.progressStartValue = Number(progress.progressStartValue);
  if (typeof progress.finishedAt === 'string') out.finishedAt = progress.finishedAt;
  if (typeof progress.targetTag === 'string') out.targetTag = progress.targetTag;
  if (typeof progress.canCancel === 'boolean') out.canCancel = progress.canCancel;

  if (hasNumericValue(progress.progress)) out.progress = Number(progress.progress);
  if (hasNumericValue(progress.downloadProgress)) out.downloadProgress = Number(progress.downloadProgress);
  if (hasNumericValue(progress.extractProgress)) out.extractProgress = Number(progress.extractProgress);
  if (typeof progress.message === 'string') out.message = progress.message;
  if (typeof progress.headline === 'string') out.headline = progress.headline;
  if (typeof progress.detail === 'string') out.detail = progress.detail;
  if (progress.type === 'developer_project' && typeof progress.developerOutput === 'string') {
    out.developerOutput = progress.developerOutput.slice(-12_000);
  }
  if (typeof progress.phase === 'string' || progress.phase === null) out.phase = progress.phase;
  if (typeof progress.indeterminate === 'boolean') out.indeterminate = progress.indeterminate;
  if (typeof progress.uiReady === 'boolean') out.uiReady = progress.uiReady;
  if (Array.isArray(progress.steps)) {
    out.steps = progress.steps
      .filter((step) => isPlainObject(step) && typeof step.label === 'string')
      .map((step) => ({
        id: typeof step.id === 'string' ? step.id : '',
        label: step.label,
        status: typeof step.status === 'string' ? step.status : 'pending'
      }));
  }
  if (typeof progress.error === 'string') out.error = progress.error;
  if (typeof progress.errorCode === 'string') out.errorCode = progress.errorCode;
  if (isPlainObject(progress.workspaceMigration)) {
    const migration = {};
    const cleanText = (value, maxLength = 160) => String(value || '')
      .trim()
      .replace(/[^\x20-\x7E]/g, '')
      .slice(0, maxLength);
    for (const key of ['sourceName', 'sourceContainerName', 'replacementName', 'replacementContainerName', 'mountTarget']) {
      const value = cleanText(progress.workspaceMigration[key]);
      if (value) migration[key] = value;
    }
    if (Object.keys(migration).length) out.workspaceMigration = migration;
  }

  return out.opId ? out : null;
}


function sendDockerManagerEvent(channel, payload) {
  if (showingApp && !closing) native.publish(channel, payload);
}

function scheduleRuntimeSetupResume() {
  if (typeof dockerManager.resumeRuntimeSetupIfPending !== 'function') return;
  setTimeout(() => {
    dockerManager.resumeRuntimeSetupIfPending().catch((error) => {
      console.error('[docker-manager] runtime setup resume failed', error);
    });
  }, 1500);
}

function scheduleComputerUseSetupResume() {
  if (!pendingComputerUseResume) return;
  setTimeout(async () => {
    const identity = pendingComputerUseResume;
    pendingComputerUseResume = null;
    try {
      const target = await resolveInstanceUiTarget({
        kind: identity.kind,
        ...(identity.kind === 'remote' ? { instanceId: identity.id } : { containerId: identity.id })
      });
      const opened = await openInstanceTab(target);
      const tab = instanceTabs.get(opened?.tabId);
      if (tab) {
        tab.openComputerUseSetupAfterRestart = true;
        tab.computerUseSetupStarted = false;
        void maybeStartComputerUseSetup(tab, tab.hostAccess);
      }
    } catch (error) {
      console.error('[host-gateway] unable to resume Computer Use setup', error);
    }
  }, 1500).unref?.();
}

dockerManager.events.on('state', (state) => {
  try {
    sendDockerManagerEvent('docker-manager:state', sanitizeDockerManagerState(state));
  } catch {
    // ignore
  }
});

dockerManager.events.on('host-access-computer-use-enabled', (identity = {}) => {
  const key = hostAccessInstanceKey(identity.kind, identity.id);
  if (key) pendingComputerUseSetup.add(key);
});

dockerManager.events.on('progress', (progress) => {
  const sanitized = sanitizeDockerManagerProgress(progress);
  if (sanitized) sendDockerManagerEvent('docker-manager:progress', sanitized);
});

native.handle('docker-manager:getState', async () => {
  try {
    const state = SMOKE ? smokeState() : await dockerManager.getDockerManagerState();
    return sanitizeDockerManagerState(state);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:refresh', async (_event, body) => {
  try {
    const forceRefresh = !isPlainObject(body) || body.forceRefresh !== false;
    const state = SMOKE ? smokeState() : await dockerManager.refreshDockerManager({ forceRefresh });
    return sanitizeDockerManagerState(state);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:setHostAccessSettings', async (_event, body) => {
  try {
    if (!isPlainObject(body)) {
      return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid Host access settings' });
    }
    const update = {
      defaults: isPlainObject(body.defaults) ? body.defaults : undefined
    };
    if (typeof body.onboardingComplete === 'boolean') {
      update.onboardingComplete = body.onboardingComplete;
    }
    const saved = await dockerManager.setHostAccessSettings(update);
    for (const tab of instanceTabs.values()) void restartHostGatewayForTab(tab);
    return publicHostAccessSettings(saved);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:setSettings', async (_event, body) => {
  try {
    if (!isPlainObject(body)) {
      return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid Settings request' });
    }
    const ports = isPlainObject(body.portPreferences) ? body.portPreferences : {};
    const storage = isPlainObject(body.storagePreferences) ? body.storagePreferences : {};
    const defaults = isPlainObject(body.instanceDefaults) ? body.instanceDefaults : {};
    const hostAccess = isPlainObject(body.hostAccess) ? body.hostAccess : {};
    const a0Tag = isPlainObject(body.a0Tag) ? body.a0Tag : {};
    const saved = await dockerManager.setSettings({
      portPreferences: { ui: ports.ui, ssh: ports.ssh },
      storagePreferences: {
        mode: typeof storage.mode === 'string' ? storage.mode : '',
        hostRoot: typeof storage.hostRoot === 'string' ? storage.hostRoot : '',
        hostPathMode: typeof storage.hostPathMode === 'string' ? storage.hostPathMode : '',
        volumePrefix: typeof storage.volumePrefix === 'string' ? storage.volumePrefix : ''
      },
      instanceDefaults: { models: isPlainObject(defaults.models) ? defaults.models : {} },
      hostAccess: {
        onboardingComplete: hostAccess.onboardingComplete === true,
        defaults: isPlainObject(hostAccess.defaults) ? hostAccess.defaults : {}
      },
      a0Tag: {
        version: 1,
        enabled: a0Tag.enabled === true,
        instanceKey: typeof a0Tag.instanceKey === 'string' ? a0Tag.instanceKey : '',
        defaultProfile: typeof a0Tag.defaultProfile === 'string' ? a0Tag.defaultProfile : ''
      }
    });
    for (const tab of instanceTabs.values()) void restartHostGatewayForTab(tab);
    await a0TagController?.sync?.(saved.a0Tag);
    const sanitized = sanitizeDockerManagerState({
      portPreferences: saved.portPreferences,
      storagePreferences: saved.storagePreferences,
      instanceDefaults: saved.instanceDefaults
    });
    return {
      portPreferences: sanitized.portPreferences,
      storagePreferences: sanitized.storagePreferences,
      instanceDefaults: sanitized.instanceDefaults,
      hostAccess: publicHostAccessSettings(saved.hostAccess),
      a0Tag: publicA0TagState(saved.a0Tag),
      saved: {
        portPreferences: saved.saved?.portPreferences === true,
        storagePreferences: saved.saved?.storagePreferences === true,
        instanceDefaults: saved.saved?.instanceDefaults === true,
        hostAccess: saved.saved?.hostAccess === true,
        a0Tag: saved.saved?.a0Tag === true
      }
    };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:getA0TagProfiles', async (_event, body) => {
  try {
    if (!isPlainObject(body) || typeof body.instanceKey !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Choose an Agent Zero Instance.' });
    }
    if (!a0TagController) {
      return dockerManager.toErrorResponse({ code: 'A0_TAG_NOT_READY', message: 'A0 Tag is still starting.' });
    }
    return await a0TagController.getProfiles(body.instanceKey);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:setInstanceHostAccess', async (_event, body) => {
  try {
    if (!isPlainObject(body)) {
      return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid Host access settings' });
    }
    const tab = typeof body.tabId === 'string' ? instanceTabs.get(body.tabId) : null;
    const identity = hostAccessIdentity(tab) || {
      kind: body.kind === 'remote' ? 'remote' : 'local',
      id: typeof body.id === 'string' ? body.id : ''
    };
    const config = isPlainObject(body.config) ? body.config : {};
    const key = hostAccessInstanceKey(identity.kind, identity.id);
    const settings = await dockerManager.getHostAccessSettings();
    const existing = key ? settings.instances?.[key] : null;
    const previous = resolveInstanceHostAccess(settings, identity);
    const saved = await dockerManager.setInstanceHostAccess(identity.kind, identity.id, config);
    const previousComputerUse = existing != null &&
      previous.configured === true &&
      previous.masterEnabled !== false &&
      previous.scopes?.computer_use === true;
    const nextComputerUse = saved.configured === true &&
      saved.masterEnabled !== false &&
      saved.scopes?.computer_use === true;
    if (!previousComputerUse && nextComputerUse && saved.key) pendingComputerUseSetup.add(saved.key);
    for (const candidate of instanceTabs.values()) {
      const candidateIdentity = hostAccessIdentity(candidate);
      if (candidateIdentity?.kind === identity.kind && candidateIdentity.id === identity.id) {
        if (!previousComputerUse && nextComputerUse) {
          candidate.forcePromptComputerUseSetup = true;
          candidate.computerUseSetupStarted = false;
          pendingComputerUseSetup.delete(saved.key);
        }
        setTabHostAccess(candidate, candidate.hostAccess || hostAccessStatus('disconnected'), saved);
        void restartHostGatewayForTab(candidate);
      }
    }
    return saved;
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:chooseHostAccessFolder', async (event, body) => {
  try {
    const requested = isPlainObject(body) ? existingDirectoryPath(body.defaultPath) : '';
    const options = {
      title: 'Choose Host access folder',
      buttonLabel: 'Use this folder',
      defaultPath: requested || os.homedir(),
      properties: ['openDirectory', 'createDirectory']
    };
    const ownerWindow = event.surface;
    const result = await choose(ownerWindow, options);
    if (result?.canceled) return { canceled: true, path: '' };
    const folder = existingDirectoryPath(result?.filePaths?.[0]);
    if (!folder) {
      return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Choose an existing folder.' });
    }
    return { canceled: false, path: folder };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:retryHostGateway', async (_event, body) => {
  try {
    const tab = isPlainObject(body) ? instanceTabs.get(String(body.tabId || '')) : null;
    if (!tab) throw createTabTargetError('INSTANCE_NOT_FOUND', 'Instance tab not found.');
    const status = await restartHostGatewayForTab(tab);
    return status || tab.hostAccess;
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:hostGatewayCommand', async (_event, body) => {
  try {
    if (!isPlainObject(body)) {
      return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid Host access command' });
    }
    const tabId = String(body.tabId || '');
    if (!instanceTabs.has(tabId)) throw createTabTargetError('INSTANCE_NOT_FOUND', 'Instance tab not found.');
    const action = String(body.action || '');
    const tab = instanceTabs.get(tabId);
    if (action === 'disconnect') {
      const status = disconnectHostGatewayForTab(tab);
      if (!status) throw createTabTargetError('GATEWAY_NOT_RUNNING', 'Host gateway is not running.');
      return { accepted: true, status };
    }
    if (action === 'reconnect') {
      const status = await reconnectHostGatewayForTab(tab);
      if (!status) throw createTabTargetError('RECONNECT_UNAVAILABLE', 'Host access is not waiting to reconnect.');
      return { accepted: true, status };
    }
    if (action === 'restart_computer_use') {
      if (process.platform !== 'darwin') {
        return dockerManager.toErrorResponse({
          code: 'UNSUPPORTED_PLATFORM',
          message: 'Computer Use restart recovery is available on macOS.'
        });
      }
      const identity = hostAccessIdentity(tab);
      if (!identity) throw createTabTargetError('INSTANCE_NOT_FOUND', 'Instance identity is unavailable.');
      if (projectDirty) {
        throw createTabTargetError('UNSAVED_CHANGES', 'Save your Docker project changes in Advanced before restarting Launcher.');
      }
      const hostPid = process.ppid;
      if (!Number.isSafeInteger(hostPid) || hostPid <= 0) {
        throw createTabTargetError('RESTART_UNAVAILABLE', 'Launcher could not prepare to restart.');
      }
      // Keep the dirty check, small handoff and restart request in one turn.
      fsSync.writeFileSync(RESUME_FILE, JSON.stringify({ ...identity, hostPid, time: Date.now() }), { mode: 0o600 });
      native.post('app.restart');
      return { accepted: true, restarting: true };
    }
    if (!['prepare_browser', 'rearm_computer_use', 'setup_computer_use'].includes(action)) {
      return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Unsupported Host access command' });
    }
    if (action === 'setup_computer_use' && !gatewaySupportsComputerUseSetup(tab.hostAccess)) {
      return dockerManager.toErrorResponse({
        code: 'CLI_UPDATE_REQUIRED',
        message: 'Update A0 CLI to finish Computer Use setup.'
      });
    }
    if (action === 'setup_computer_use' && body.prompt === true && process.platform === 'darwin') {
      if (tab.macAccessibilitySetupPromise) {
        await tab.macAccessibilitySetupPromise;
        return {
          accepted: true,
          result: tab.hostAccess?.gateway?.status?.computer_use?.setup || { state: 'checking' }
        };
      }
      const accessibility = await prepareLauncherMacAccessibility(tab, { prompt: true });
      if (!accessibility.granted) {
        return {
          accepted: true,
          result: tab.hostAccess?.gateway?.status?.computer_use?.setup || {
            state: 'accessibility_required',
            accessibility: 'required'
          }
        };
      }
    }
    const result = action === 'setup_computer_use'
      ? await requestComputerUseSetup(tab, { prompt: body.prompt === true })
      : await hostGatewaySupervisor.request(
        hostGatewayLeaseKey(tab),
        { action },
        { timeoutMs: action === 'rearm_computer_use' ? 150000 : HOST_BROWSER_PREPARE_TIMEOUT_MS }
      );
    return { accepted: true, result };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:install', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const tag = typeof body.tag === 'string' ? body.tag : '';
    const accepted = await dockerManager.installOrSync(tag, {
      operationType: body.operationType === 'update' ? 'update' : '',
      presentation: body.presentation === 'toast' ? 'toast' : ''
    });
    if (!accepted || typeof accepted.opId !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INTERNAL_ERROR', message: 'Install did not return an opId' });
    }
    return { opId: accepted.opId };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:removeInstalledImage', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const tag = typeof body.tag === 'string' ? body.tag : '';
    return await dockerManager.removeInstalledImage(tag);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:startActive', async () => {
  try {
    const accepted = await dockerManager.startActiveInstance();
    if (!accepted || typeof accepted.opId !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INTERNAL_ERROR', message: 'Start did not return an opId' });
    }
    return { opId: accepted.opId };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:stopActive', async () => {
  try {
    const accepted = await dockerManager.stopActiveInstance();
    if (!accepted || typeof accepted.opId !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INTERNAL_ERROR', message: 'Stop did not return an opId' });
    }
    return { opId: accepted.opId };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:stopLocalInstance', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const containerId = typeof body.containerId === 'string' ? body.containerId : '';
    const accepted = await dockerManager.stopLocalInstance(containerId);
    if (!accepted || typeof accepted.opId !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INTERNAL_ERROR', message: 'Stop did not return an opId' });
    }
    return { opId: accepted.opId, queued: accepted.queued === true, background: accepted.background === true };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:restartLocalInstance', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const containerId = typeof body.containerId === 'string' ? body.containerId : '';
    const accepted = await dockerManager.restartLocalInstance(containerId);
    if (!accepted || typeof accepted.opId !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INTERNAL_ERROR', message: 'Restart did not return an opId' });
    }
    return { opId: accepted.opId, queued: accepted.queued === true, background: accepted.background === true };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:startLocalInstance', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const containerId = typeof body.containerId === 'string' ? body.containerId : '';
    const accepted = await dockerManager.startLocalInstance(containerId);
    if (!accepted || typeof accepted.opId !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INTERNAL_ERROR', message: 'Start did not return an opId' });
    }
    return { opId: accepted.opId, queued: accepted.queued === true, background: accepted.background === true };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:cloneLocalInstance', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const containerId = typeof body.containerId === 'string' ? body.containerId : '';
    const workspaceCategories = Array.isArray(body.workspaceCategories) || isPlainObject(body.workspaceCategories)
      ? body.workspaceCategories
      : null;
    const accepted = await dockerManager.cloneLocalInstance(containerId, { workspaceCategories });
    if (!accepted || typeof accepted.opId !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INTERNAL_ERROR', message: 'Clone did not return an opId' });
    }
    return { opId: accepted.opId };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:migrateLocalInstanceStorage', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const containerId = typeof body.containerId === 'string' ? body.containerId : '';
    const accepted = await dockerManager.migrateLocalInstanceStorage(containerId, {
      storageMode: typeof body.storageMode === 'string' ? body.storageMode : '',
      hostRoot: typeof body.hostRoot === 'string' ? body.hostRoot : '',
      hostPathMode: typeof body.hostPathMode === 'string' ? body.hostPathMode : '',
      volumeName: typeof body.volumeName === 'string' ? body.volumeName : ''
    });
    if (!accepted || typeof accepted.opId !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INTERNAL_ERROR', message: 'Migration did not return an opId' });
    }
    return { opId: accepted.opId };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:backupLocalInstance', async (event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const containerId = typeof body.containerId === 'string' ? body.containerId : '';
    const outputPath = await chooseBackupSavePath(event.surface);
    if (!outputPath) return { canceled: true };
    const accepted = await dockerManager.backupLocalInstance(containerId, outputPath);
    if (!accepted || typeof accepted.opId !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INTERNAL_ERROR', message: 'Backup did not return an opId' });
    }
    return { opId: accepted.opId };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:restoreLocalInstance', async (event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const containerId = typeof body.containerId === 'string' ? body.containerId : '';
    const inputPath = await chooseBackupRestorePath(event.surface);
    if (!inputPath) return { canceled: true };
    const accepted = await dockerManager.restoreLocalInstance(containerId, inputPath);
    if (!accepted || typeof accepted.opId !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INTERNAL_ERROR', message: 'Restore did not return an opId' });
    }
    return { opId: accepted.opId };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:setRetentionPolicy', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const keepCount = body.keepCount;
    const policy = await dockerManager.setRetentionPolicy(keepCount);
    return { keepCount: policy.keepCount };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:setPortPreferences', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const ui = body.ui;
    const ssh = body.ssh;
    const prefs = await dockerManager.setPortPreferences({ ui, ssh });
    return { ui: prefs.ui, ssh: prefs.ssh };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:setStoragePreferences', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const prefs = await dockerManager.setStoragePreferences({
      mode: typeof body.mode === 'string' ? body.mode : '',
      hostRoot: typeof body.hostRoot === 'string' ? body.hostRoot : '',
      hostPathMode: typeof body.hostPathMode === 'string' ? body.hostPathMode : '',
      volumePrefix: typeof body.volumePrefix === 'string' ? body.volumePrefix : ''
    });
    return sanitizeDockerManagerState({ storagePreferences: prefs }).storagePreferences;
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:setInstanceDefaults', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const defaults = await dockerManager.setInstanceDefaults({
      models: isPlainObject(body.models) ? body.models : {}
    });
    return sanitizeDockerManagerState({ instanceDefaults: defaults }).instanceDefaults;
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:beginLocalSetup', async () => {
  try {
    return await dockerManager.beginLocalSetup();
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:provisionRuntime', async () => {
  try {
    const accepted = await dockerManager.provisionRuntime();
    if (!accepted || typeof accepted.opId !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INTERNAL_ERROR', message: 'Runtime setup did not return an opId' });
    }
    return { opId: accepted.opId };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:selectRuntimeEndpoint', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const id = typeof body.id === 'string' ? body.id.trim() : '';
    return await dockerManager.selectRuntimeEndpoint(id);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:addRemoteInstance', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const name = typeof body.name === 'string' ? body.name : '';
    const url = typeof body.url === 'string' ? body.url : '';
    const allowUntrustedCertificate = body.allowUntrustedCertificate === true;
    const saved = await dockerManager.addRemoteInstance({ name, url, allowUntrustedCertificate });
    const sanitized = sanitizeDockerManagerState({ remoteInstances: [saved] }).remoteInstances?.[0];
    return sanitized || dockerManager.toErrorResponse({ code: 'INVALID_REMOTE_INSTANCE', message: 'Invalid remote instance' });
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:deleteRemoteInstance', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const id = typeof body.id === 'string' ? body.id : '';
    return await dockerManager.deleteRemoteInstance(id);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:renameRemoteInstance', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const id = typeof body.id === 'string' ? body.id : '';
    const name = typeof body.name === 'string' ? body.name : '';
    const saved = await dockerManager.renameRemoteInstance(id, name);
    const sanitized = sanitizeDockerManagerState({ remoteInstances: [saved] }).remoteInstances?.[0];
    return sanitized || dockerManager.toErrorResponse({ code: 'INVALID_REMOTE_INSTANCE', message: 'Invalid remote instance' });
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:updateRemoteInstance', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const id = typeof body.id === 'string' ? body.id : '';
    const patch = {};
    if (typeof body.name === 'string') patch.name = body.name;
    if (typeof body.url === 'string') patch.url = body.url;
    if (typeof body.allowUntrustedCertificate === 'boolean') {
      patch.allowUntrustedCertificate = body.allowUntrustedCertificate;
    }
    const previous = await dockerManager.getRemoteInstance(id);
    const saved = await dockerManager.updateRemoteInstance(id, patch);
    if (saved.url !== previous.url) {
      for (const tab of instanceTabs.values()) {
        if (tab.kind === 'remote' && tab.instanceId === saved.id) closeInstanceTab(tab.id);
      }
    }
    const sanitized = sanitizeDockerManagerState({ remoteInstances: [saved] }).remoteInstances?.[0];
    return sanitized || dockerManager.toErrorResponse({ code: 'INVALID_REMOTE_INSTANCE', message: 'Invalid remote instance' });
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:chooseInstanceIcon', async (event) => {
  try {
    const types = { png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg',
      gif: 'image/gif', webp: 'image/webp', svg: 'image/svg+xml', ico: 'image/x-icon' };
    const result = await choose(event.surface, {
      title: 'Choose Instance icon',
      properties: ['openFile'],
      filters: [{ name: 'Images', extensions: Object.keys(types) }]
    });
    if (result.canceled || !result.filePaths[0]) return null;
    const filePath = result.filePaths[0];
    const type = types[path.extname(filePath).slice(1).toLowerCase()];
    const info = await fs.stat(filePath);
    if (!type || !info.isFile() || info.size > 5 * 1024 * 1024) {
      return dockerManager.toErrorResponse({ code: 'INVALID_ICON', message: 'Choose an image or SVG smaller than 5 MB.' });
    }
    const image = await fs.readFile(filePath);
    if (image.length > 5 * 1024 * 1024) {
      return dockerManager.toErrorResponse({ code: 'INVALID_ICON', message: 'Choose an image smaller than 5 MB.' });
    }
    return { dataUrl: `data:${type};base64,${image.toString('base64')}` };
  } catch {
    return dockerManager.toErrorResponse({ code: 'INVALID_ICON', message: 'Unable to open the selected image.' });
  }
});

native.handle('docker-manager:setRemoteInstanceAppearance', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const id = typeof body.id === 'string' ? body.id : '';
    const appearance = {};
    if (typeof body.color === 'string') appearance.color = body.color;
    if (typeof body.icon === 'string') appearance.icon = body.icon;
    const saved = await dockerManager.setRemoteInstanceAppearance(id, appearance);
    updateOpenInstanceAppearance('remote', id, saved);
    const sanitized = sanitizeDockerManagerState({ remoteInstances: [saved] }).remoteInstances?.[0];
    return sanitized || dockerManager.toErrorResponse({ code: 'INVALID_REMOTE_INSTANCE', message: 'Invalid remote instance' });
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:renameLocalInstance', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const containerId = typeof body.containerId === 'string' ? body.containerId : '';
    const name = typeof body.name === 'string' ? body.name : '';
    return await dockerManager.renameLocalInstance(containerId, name);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:setLocalInstanceAppearance', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const containerId = typeof body.containerId === 'string' ? body.containerId : '';
    const appearance = {};
    if (typeof body.color === 'string') appearance.color = body.color;
    if (typeof body.icon === 'string') appearance.icon = body.icon;
    const saved = await dockerManager.setLocalInstanceAppearance(containerId, appearance);
    updateOpenInstanceAppearance('local', containerId, saved);
    return saved;
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:setLocalInstanceCredentials', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const containerId = typeof body.containerId === 'string' ? body.containerId : '';
    const credentials = isPlainObject(body.credentials) ? body.credentials : body;
    return await dockerManager.setLocalInstanceCredentials(containerId, {
      username: typeof credentials.username === 'string' ? credentials.username : '',
      password: typeof credentials.password === 'string' ? credentials.password : ''
    });
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:clearLocalInstanceCredentials', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const containerId = typeof body.containerId === 'string' ? body.containerId : '';
    return await dockerManager.clearLocalInstanceCredentials(containerId);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:setRemoteInstanceCredentials', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const id = typeof body.id === 'string' ? body.id : '';
    const credentials = isPlainObject(body.credentials) ? body.credentials : body;
    return await dockerManager.setRemoteInstanceCredentials(id, {
      username: typeof credentials.username === 'string' ? credentials.username : '',
      password: typeof credentials.password === 'string' ? credentials.password : ''
    });
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:clearRemoteInstanceCredentials', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const id = typeof body.id === 'string' ? body.id : '';
    return await dockerManager.clearRemoteInstanceCredentials(id);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:deleteLocalInstance', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const containerId = typeof body.containerId === 'string' ? body.containerId : '';
    const accepted = await dockerManager.deleteLocalInstance(containerId, {
      removeStorage: body.removeStorage === true
    });
    if (!accepted || typeof accepted.opId !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INTERNAL_ERROR', message: 'Delete did not return an opId' });
    }
    return { opId: accepted.opId, queued: accepted.queued === true, background: accepted.background === true };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:deleteRetainedInstance', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const containerId = typeof body.containerId === 'string' ? body.containerId : '';
    const accepted = await dockerManager.deleteRetainedInstance(containerId);
    if (!accepted || typeof accepted.opId !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INTERNAL_ERROR', message: 'Delete did not return an opId' });
    }
    return { opId: accepted.opId };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:updateToLatest', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const dataLossAck = typeof body.dataLossAck === 'string' ? body.dataLossAck : '';
    const accepted = await dockerManager.updateToLatest(dataLossAck);
    if (!accepted || typeof accepted.opId !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INTERNAL_ERROR', message: 'Update did not return an opId' });
    }
    return { opId: accepted.opId };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:activate', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const tag = typeof body.tag === 'string' ? body.tag : '';
    const dataLossAck = typeof body.dataLossAck === 'string' ? body.dataLossAck : '';
    const options = {
      imageRef: typeof body.imageRef === 'string' ? body.imageRef : '',
      instanceName: typeof body.instanceName === 'string' ? body.instanceName : '',
      portMappings: typeof body.portMappings === 'string' ? body.portMappings : '',
      envText: typeof body.envText === 'string' ? body.envText : '',
      storageMode: typeof body.storageMode === 'string' ? body.storageMode : '',
      hostRoot: typeof body.hostRoot === 'string' ? body.hostRoot : '',
      hostPathMode: typeof body.hostPathMode === 'string' ? body.hostPathMode : '',
      volumeName: typeof body.volumeName === 'string' ? body.volumeName : '',
      credentials: isPlainObject(body.credentials)
        ? {
            username: typeof body.credentials.username === 'string' ? body.credentials.username : '',
            password: typeof body.credentials.password === 'string' ? body.credentials.password : '',
            remember: body.credentials.remember === true
          }
        : null,
      hostAccess: isPlainObject(body.hostAccess) ? body.hostAccess : null
    };
    const accepted = await dockerManager.activateTag(tag, dataLossAck, options);
    if (!accepted || typeof accepted.opId !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INTERNAL_ERROR', message: 'Activate did not return an opId' });
    }
    return { opId: accepted.opId };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:runCustomImage', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const options = {
      image: typeof body.image === 'string' ? body.image : '',
      tag: typeof body.tag === 'string' ? body.tag : '',
      instanceName: typeof body.instanceName === 'string' ? body.instanceName : '',
      portMappings: typeof body.portMappings === 'string' ? body.portMappings : '',
      envText: typeof body.envText === 'string' ? body.envText : '',
      mountsText: typeof body.mountsText === 'string' ? body.mountsText : '',
      storageMode: typeof body.storageMode === 'string' ? body.storageMode : '',
      hostRoot: typeof body.hostRoot === 'string' ? body.hostRoot : '',
      hostPathMode: typeof body.hostPathMode === 'string' ? body.hostPathMode : '',
      volumeName: typeof body.volumeName === 'string' ? body.volumeName : '',
      pull: body.pull !== false
    };
    const accepted = await dockerManager.runCustomImage(options);
    if (!accepted || typeof accepted.opId !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INTERNAL_ERROR', message: 'Custom image run did not return an opId' });
    }
    return { opId: accepted.opId };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:openDeveloperProject', async (event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const mode = body.mode === 'file' ? 'file' : 'folder';
    const ownerId = PROJECT_OWNER;
    const project = await chooseDeveloperProject(event.surface, ownerId, mode);
    return project;
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:saveDeveloperProjectFile', async (event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    return await developerProjects.saveDeveloperProjectFile(
      PROJECT_OWNER,
      typeof body.projectToken === 'string' ? body.projectToken : '',
      typeof body.fileName === 'string' ? body.fileName : '',
      typeof body.content === 'string' ? body.content : ''
    );
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:exportDeveloperFile', async (event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    return await exportDeveloperFile(
      event.surface,
      typeof body.fileName === 'string' ? body.fileName : '',
      typeof body.content === 'string' ? body.content : ''
    );
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:inspectDeveloperProject', async (event, body) => {
  try {
    if (!isPlainObject(body) || !['validate', 'logs'].includes(body.action)) {
      return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid developer project action' });
    }
    const target = await developerProjects.developerProjectTarget(
      PROJECT_OWNER,
      typeof body.projectToken === 'string' ? body.projectToken : '',
      typeof body.fileName === 'string' ? body.fileName : ''
    );
    const result = await dockerManager.inspectDeveloperProject({ ...target, action: body.action });
    return {
      ok: result?.ok === true,
      action: result?.action === 'logs' ? 'logs' : 'validate',
      output: typeof result?.output === 'string' ? result.output.slice(-12_000) : ''
    };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:runDeveloperProject', async (event, body) => {
  try {
    if (!isPlainObject(body) || !['build', 'up', 'stop', 'down'].includes(body.action)) {
      return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid developer project action' });
    }
    const target = await developerProjects.developerProjectTarget(
      PROJECT_OWNER,
      typeof body.projectToken === 'string' ? body.projectToken : '',
      typeof body.fileName === 'string' ? body.fileName : ''
    );
    const accepted = await dockerManager.runDeveloperProject({
      ...target,
      action: body.action,
      imageTag: typeof body.imageTag === 'string' ? body.imageTag : ''
    });
    if (!accepted || typeof accepted.opId !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INTERNAL_ERROR', message: 'Docker project action did not return an opId' });
    }
    return { opId: accepted.opId };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:activateRetainedInstance', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const containerId = typeof body.containerId === 'string' ? body.containerId : '';
    const dataLossAck = typeof body.dataLossAck === 'string' ? body.dataLossAck : '';
    const accepted = await dockerManager.activateRetainedInstance(containerId, dataLossAck);
    if (!accepted || typeof accepted.opId !== 'string') {
      return dockerManager.toErrorResponse({ code: 'INTERNAL_ERROR', message: 'Rollback did not return an opId' });
    }
    return { opId: accepted.opId };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:cancel', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const opId = typeof body.opId === 'string' ? body.opId : '';
    const result = await dockerManager.cancelOperation(opId);
    return { canceled: !!result?.canceled };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:getInventory', async () => {
  try {
    const inventory = SMOKE ? smokeState() : await dockerManager.getDockerInventory();
    return {
      ...inventory,
      hostAccess: publicHostAccessSettings(inventory?.hostAccess),
      a0Tag: publicA0TagState(inventory?.a0Tag)
    };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:getLocalInstanceLogs', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const containerId = typeof body.containerId === 'string' ? body.containerId : '';
    const maxLines = body.maxLines;
    const result = await dockerManager.getLocalInstanceLogs(containerId, { maxLines });
    return sanitizeContainerLogsResult(result);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:openLocalInstanceStorageFolder', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const containerId = typeof body.containerId === 'string' ? body.containerId : '';
    const result = await dockerManager.getLocalInstanceStorageFolder(containerId);
    return await openHostFolder(result?.path || '');
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:removeVolume', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const volumeName = typeof body.volumeName === 'string' ? body.volumeName : '';
    return await dockerManager.removeVolume(volumeName);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:pruneVolumes', async () => {
  try {
    const result = await dockerManager.pruneVolumes();
    return { pruned: true, result };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:installDocker', async () => {
  try {
    return await installDockerDesktop();
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:getInstanceTabs', async ({ surface }) => {
  try {
    const tab = instanceTabs.get(surface);
    if (tab?.detaching) await tab.detaching;
    return getInstanceTabsSnapshot();
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:setInstanceTabBounds', async (_event, body) => {
  try {
    // Bounds reporting is renderer->shell viewport telemetry. It must NOT emit
    // a tab-state event: the renderer reacts to that event by re-measuring and
    // calling setInstanceTabBounds again, which loops indefinitely.
    instanceTabBounds = sanitizeInstanceTabBounds(body);
    applyActiveInstanceTabBounds();
    return { updated: !!instanceTabBounds };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:openInstanceUi', async (_event, body) => {
  try {
    const target = await resolveInstanceUiTarget(body);
    return await openInstanceTab(target);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:selectInstanceTab', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    return setActiveInstanceTab(getInstanceTabIdFromRequest(body));
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:selectInstanceHome', async () => {
  try {
    return selectInstanceHome();
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:reorderInstanceTabs', async (_event, body) => {
  try {
    if (!isPlainObject(body) || !Array.isArray(body.ids)) {
      return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    }
    return setInstanceTabOrder(body.ids);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:closeInstanceTab', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    return closeInstanceTab(getInstanceTabIdFromRequest(body));
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:reloadInstanceTab', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    return await reloadInstanceTab(getInstanceTabIdFromRequest(body));
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:detachInstanceTab', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    return await detachInstanceTab(getInstanceTabIdFromRequest(body));
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:reattachInstanceTab', async (event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const tab = instanceTabs.get(getInstanceTabIdFromRequest(body));
    if (tab?.detaching && tab.id === event.surface) await tab.detaching;
    if (!tab?.detached || tab.id !== event.surface) {
      throw createTabTargetError('INSTANCE_NOT_FOUND', 'Detached Instance tab not found.');
    }
    return await reattachInstanceTab(tab.id);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:setDetachedInstanceContentVisible', async (event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const tab = instanceTabs.get(getInstanceTabIdFromRequest(body));
    if (tab?.detaching && tab.id === event.surface) await tab.detaching;
    if (!tab?.detached || tab.id !== event.surface) {
      throw createTabTargetError('INSTANCE_NOT_FOUND', 'Detached Instance tab not found.');
    }
    tab.detachedContentVisible = body.visible !== false;
    applyDetachedInstanceBounds(tab);
    return { visible: tab.detachedContentVisible };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:openUi', async () => {
  try {
    const target = await resolveInstanceUiTarget({ kind: 'local' });
    return await openInstanceTab(target);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:openContainerUi', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const containerId = typeof body.containerId === 'string' ? body.containerId : '';
    const target = await resolveInstanceUiTarget({ kind: 'local', containerId });
    return await openInstanceTab(target);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:openRemoteInstance', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const id = typeof body.id === 'string' ? body.id : '';
    const target = await resolveInstanceUiTarget({ kind: 'remote', instanceId: id });
    return await openInstanceTab(target);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:openHomepage', async () => {
  try {
    return await openPublicResourceLink('apiDashboard');
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:openResourceLink', async (_event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const id = typeof body.id === 'string' ? body.id : '';
    return await openPublicResourceLink(id);
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:openCliTerminal', async (event, body) => {
  try {
    if (!isPlainObject(body)) return dockerManager.toErrorResponse({ code: 'INVALID_INPUT', message: 'Invalid request' });
    const kind = typeof body.kind === 'string' ? body.kind : '';
    const host = typeof body.host === 'string' ? body.host : '';
    const containerId = typeof body.containerId === 'string' ? body.containerId : '';
    const instanceId = typeof body.instanceId === 'string' ? body.instanceId : '';
    const ownerWindow = event.surface;
    return await openA0CliTerminal(host, ownerWindow, { kind, containerId, instanceId });
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});

native.handle('docker-manager:installCli', async () => {
  let resume;
  try {
    resume = await pauseHostGatewaysForCli({ retryMissing: true });
    const cli = await ensureA0CliInstalled({ force: true });
    return { installed: true, command: cli ? 'a0' : '' };
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  } finally {
    resume?.();
  }
});

native.handle('docker-manager:openDockerLoginTerminal', async () => {
  try {
    return await openDockerLoginTerminal();
  } catch (error) {
    return dockerManager.toErrorResponse(error);
  }
});


function initTag() {
  const a0TagOverlay = new A0TagOverlay({
    native,
    getMicrophoneStatus: () => a0TagController?.getComposerMicrophoneStatus?.(),
    startMicrophone: () => a0TagController?.startComposerMicrophone?.(),
    cancelMicrophone: () => a0TagController?.cancelComposerMicrophone?.(),
    selectAttachments: (kind, parentWindow) => selectA0TagAttachments(kind, parentWindow)
  });
  gnomeA0TagShortcut = new GnomeA0TagShortcut();
  gnomeA0TagShortcut.cleanup();
  a0TagController = new A0TagController({
    getConfig: () => dockerManager.getA0TagSettings(),
    resolveLease: (instanceKey) => resolveA0TagLease(instanceKey),
    request: (instanceKey, payload, options) => requestA0TagGateway(instanceKey, payload, options),
    resolveLaunch: (instanceKey) => resolveA0TagLaunch(instanceKey),
    microphoneStatus: (instanceKey) => a0TagMicrophoneStatus(instanceKey),
    transcribeMicrophone: transcribeA0TagMicrophone,
    cancelMicrophone: (instanceKey) => cancelA0TagInstanceMicrophone(instanceKey),
    native,
    registerFallback: () => gnomeA0TagShortcut.register(),
    unregisterFallback: () => gnomeA0TagShortcut.unregister(),
    overlay: a0TagOverlay,
    onState: publishA0TagRuntime
  });
  if (process.platform === 'linux') {
    process.on('SIGUSR2', () => { void a0TagController?.invoke?.(); });
  }
  void a0TagController.sync().catch(() => console.warn('[a0-tag] Unable to initialize.'));
}

async function start() {
  if (!SMOKE) {
    pendingComputerUseResume = await takeComputerUseResume();
    initTag();
    void cleanupWindowsInstaller({ packaged: PACKAGED, userDataPath: USER_DATA_DIR, version: APP_VERSION });
    void ensureA0CliInstalled().catch(() => console.warn('[a0-cli] Automatic maintenance failed.'));
  }
  // One bounded lookup supplies both version checks. Local development and
  // the smoke fixture never request a release.
  const latest = PACKAGED && !SMOKE ? getRelease(GITHUB_REPO, '', false) : undefined;
  const check = updater?.check({ latest });
  content = await resolveContent({
    localRepo: LOCAL_REPO_DIR, repo: GITHUB_REPO, version: APP_VERSION,
    userDataPath: USER_DATA_DIR, scratch: process.env.A0_LAUNCHER_SCRATCH_DIR, latest
  });
  await check;
  if (launcherUpdate.state === 'update-available') {
    publishLauncherUpdate(launcherUpdate);
  } else {
    await continueToAppContent();
  }
}

async function shutdown() {
  closing = true;
  a0TagController?.dispose?.();
  developerProjects.closeDeveloperProjects(PROJECT_OWNER);
  cleanupInstanceTabs();
  hostGatewaySupervisor.stopAll('app_quit');
  if (hostGatewaySupervisor.pendingStopCount()) await hostGatewaySupervisor.waitForStopped(8500);
}

const startupActions = new Set([
  'check-launcher-update', 'download-launcher-update', 'install-launcher-update', 'continue-after-launcher-update'
]);

function authorize(surface, action, body) {
  if (closing) return false;
  if (SMOKE && !smokeAction(action, body)) return false;
  if (surface === 'startup') return !showingApp && startupActions.has(action);
  if (!showingApp) return false;
  // native.start checks the registered handler map first. No renderer can
  // reach private native/worker messages or impersonate another window.
  if (surface === 'main') return true;
  const tab = instanceTabs.get(surface);
  if (!tab || !(tab.detached || tab.detaching)) return false;
  switch (action) {
    case 'launcher-shortcut':
    case 'docker-manager:getInstanceTabs':
    case 'docker-manager:chooseInstanceIcon':
    case 'docker-manager:chooseHostAccessFolder':
      return true;
    case 'docker-manager:retryHostGateway':
    case 'docker-manager:hostGatewayCommand':
    case 'docker-manager:setInstanceHostAccess':
      return body?.tabId === surface;
    case 'docker-manager:reattachInstanceTab':
    case 'docker-manager:reloadInstanceTab':
    case 'docker-manager:setDetachedInstanceContentVisible':
      return getInstanceTabIdFromRequest(body) === surface;
    case 'docker-manager:setRemoteInstanceAppearance':
      return tab.kind === 'remote' && body?.id === tab.instanceId;
    case 'docker-manager:setLocalInstanceAppearance':
      return tab.kind === 'local' && !!tab.containerId && body?.containerId === tab.containerId;
    default:
      return SMOKE && action === 'smoke.report';
  }
}

// Only enabled by the host's --smoke-test mode with an ephemeral profile.
// Never let synthetic UI actions mutate the user's Docker state or invoke CLI.
function smokeAction(action, body) {
  if (action === 'docker-manager:openInstanceUi') return body?.kind === 'remote';
  return [
    'get-app-version', 'get-content-version', 'get-shell-icon-data-url', 'get-launcher-update-status',
    'docker-manager:getState', 'docker-manager:getInventory', 'docker-manager:refresh',
    'docker-manager:getInstanceTabs', 'docker-manager:setInstanceTabBounds',
    'docker-manager:selectInstanceTab', 'docker-manager:selectInstanceHome',
    'docker-manager:closeInstanceTab', 'docker-manager:detachInstanceTab',
    'docker-manager:reattachInstanceTab', 'docker-manager:reloadInstanceTab',
    'docker-manager:setDetachedInstanceContentVisible', 'docker-manager:reorderInstanceTabs',
    'launcher-shortcut', 'smoke.report'
  ].includes(action);
}

function smokeState() {
  const url = process.env.A0_LAUNCHER_SMOKE_URL;
  if (!/^http:\/\/127\.0\.0\.1:\d{1,5}\/$/.test(url)) throw new Error('Missing test server.');
  return {
    onboarding: 'complete',
    dockerAvailable: false,
    remoteInstances: [
      { id: 'fixture', name: 'Rune fixture', url, health: { status: 'online' },
        launcherCredentials: { saved: true, needsReentry: true } },
      { id: 'second', name: 'Signed-in fixture', url: url + 'signed-in', health: { status: 'online' } }
    ],
    versions: [], containers: [], retainedInstances: [], backgroundOperations: []
  };
}

function smokeCredentials(target) {
  if (target.instanceId === 'second' && target.url === smokeState().remoteInstances[1].url) {
    return { username: 'fixture', password: 'synthetic' };
  }
  return null;
}

if (SMOKE) {
  native.handle('smoke.report', async ({ surface }, body) => {
    if (body?.probe) {
      const tab = instanceTabs.get(body.probe);
      if (!tab?.canReload || (surface !== 'main' && surface !== tab.id)) return false;
      // A tab may still have a full-sized viewport in its former window.
      if (process.platform === 'darwin' &&
          !await native.request('smoke.ownsTab', { id: tab.id, surface })) return false;
      // A fixed read from a live page verifies both the embedding and the
      // correlated result path used by Agent Zero's own page helpers.
      const session = await tab.browser.executeJavaScript(
        'innerWidth > 320 && innerHeight > 200 && !document.cookie.includes("session=") && ' +
        'fetch("/session", {cache: "no-store"}).then(response => response.text())'
      );
      return session === (tab.instanceId === 'second' ? 'signed-in' : 'guest');
    }
    console.error('[smoke]', surface, String(body?.step || '').slice(0, 320));
    if (typeof body?.ok === 'boolean') native.post('smoke.finish', { ok: body.ok && surface === 'main' });
  });
}

native.start({ authorize, shutdown });
void start().catch(error => {
  if (SMOKE) console.error(error);
  native.post('startup.error', { message: 'Launcher could not initialize. Check the installation and try again.' });
});
