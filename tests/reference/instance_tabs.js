const INSTANCE_COLOR_IDS = new Set(['blue', 'green', 'rose', 'amber', 'violet', 'cyan', 'coral']);
const INSTANCE_ICON_IDS = new Set([
  'language',
  'smart_toy',
  'psychology',
  'terminal',
  'rocket_launch',
  'hub',
  'science',
  'code',
  'memory',
  'explore',
  'bolt',
  'shield',
  'auto_awesome',
  'favorite'
]);

function normalizeInstanceColor(value) {
  const id = String(value || '').trim().toLowerCase();
  return INSTANCE_COLOR_IDS.has(id) || /^#[0-9a-f]{6}$/.test(id) ? id : '';
}

function normalizeInstanceIcon(value) {
  const image = normalizeInstanceFavicon(value);
  if (image) return image;
  const id = String(value || '').trim().toLowerCase();
  return INSTANCE_ICON_IDS.has(id) ? id : '';
}

const INSTANCE_FAVICON_TYPES = new Set([
  'image/png', 'image/jpeg', 'image/gif', 'image/webp', 'image/svg+xml',
  'image/x-icon', 'image/vnd.microsoft.icon'
]);
const MAX_INSTANCE_FAVICON_BYTES = 64 * 1024;

function normalizeInstanceFavicon(value) {
  if (typeof value !== 'string' || value.length > 96 * 1024) return '';
  const match = value.match(/^data:([^;,]+);base64,([A-Za-z0-9+/]+={0,2})$/);
  return match && INSTANCE_FAVICON_TYPES.has(match[1])
    && Buffer.byteLength(match[2], 'base64') <= MAX_INSTANCE_FAVICON_BYTES ? value : '';
}

function parseHttpUrl(value) {
  if (typeof value !== 'string') {
    return null;
  }

  const trimmed = value.trim();
  if (!trimmed || trimmed.length > 16384 || /[\x00-\x1F\x7F]/.test(trimmed)) {
    return null;
  }

  let url;
  try {
    url = new URL(trimmed);
  } catch (_error) {
    return null;
  }

  if (url.protocol !== 'http:' && url.protocol !== 'https:') {
    return null;
  }

  if (url.username || url.password) {
    return null;
  }

  if (!url.hostname || url.port === '0' || url.href.length > 16384) {
    return null;
  }

  return url;
}

function normalizeHttpUrl(value) {
  const url = parseHttpUrl(value);
  return url ? url.href : '';
}

function instanceUiSectionUrl(value, section) {
  const url = parseHttpUrl(value);
  if (!url) return '';
  if (String(section || '').trim() === 'self-update') {
    url.hash = 'section-self-update';
  }
  return url.href;
}

function instanceUiSectionScript(section) {
  if (String(section || '').trim() !== 'self-update') return '';
  // The splash can take 15 seconds to replace itself. Keep the retry local
  // to this page, and stop if the user has moved on to another section.
  return `(() => new Promise((resolve) => {
    const address = window.location.href;
    const deadline = Date.now() + 20000;
    const openSelfUpdate = () => {
      if (window.location.href !== address) return resolve(false);
      const openModal = window.ensureModalOpen || window.openModal;
      if (typeof openModal === 'function' && document.readyState !== 'loading') {
        openModal('settings/external/self-update-modal.html');
        resolve(true);
        return;
      }
      if (Date.now() < deadline) {
        window.setTimeout(openSelfUpdate, 200);
        return;
      }
      if (window.history && window.location) {
        window.history.replaceState(null, '', '#section-self-update');
      }
      resolve(false);
    };
    openSelfUpdate();
  }))()`;
}

function isAllowedLocalInstanceUrl(value) {
  return ['localhost', '127.0.0.1', '[::1]'].includes(parseHttpUrl(value)?.hostname);
}

function isAllowedRemoteInstanceUrl(value) {
  return Boolean(parseHttpUrl(value));
}

function isAllowedInstanceTabNavigationUrl(tab, value) {
  const initial = parseHttpUrl(tab?.url);
  const destination = parseHttpUrl(value);
  if (!initial || !destination || initial.origin !== destination.origin) return false;
  return tab.kind === 'remote' || (tab.kind === 'local' && isAllowedLocalInstanceUrl(initial.href));
}

function makeTabKey(target) {
  const safeTarget = target && typeof target === 'object' ? target : {};
  const kind = typeof safeTarget.kind === 'string' ? safeTarget.kind : '';
  const idKey = kind === 'remote' ? 'instanceId' : 'containerId';
  const id = typeof safeTarget[idKey] === 'string' ? safeTarget[idKey] : '';
  const url = normalizeHttpUrl(safeTarget.url);
  if (id) return `${kind}:${id}`;
  return `${kind}:${url}`;
}

function webUiLoginRequestForTarget(target, credentials) {
  if (!cliCredentialsAllowedForTarget(target)) return null;
  const username = typeof credentials?.username === 'string' ? credentials.username.trim() : '';
  const password = typeof credentials?.password === 'string' ? credentials.password : '';
  if (!username || !password) return null;

  const url = new URL(target.url);
  const next = url.pathname + url.search;
  return {
    url: new URL('/login', url).href,
    body: new URLSearchParams({ username, password, next }).toString()
  };
}

// The worker alone makes the /login POST and never follows a redirect.
// Redirects which preserve the POST (307/308) cannot authenticate the tab.
function instanceLoginRedirectSucceeded(target, statusCode, destination) {
  if (![301, 302, 303].includes(statusCode) || !cliCredentialsAllowedForTarget(target)) return false;
  const redirect = parseHttpUrl(destination);
  return Boolean(redirect && redirect.pathname !== '/login' &&
    isAllowedInstanceTabNavigationUrl(target, redirect.href));
}

function instanceTabLoginRecoveryTarget(tab, loginUrl) {
  const login = parseHttpUrl(loginUrl);
  if (login?.pathname !== '/login' || !cliCredentialsAllowedForTarget(tab) ||
      !isAllowedInstanceTabNavigationUrl(tab, login.href)) return null;
  const previous = new URL(tab.url);
  const url = previous.pathname === '/login' ? new URL('/', previous).href : previous.href;
  return { ...tab, url };
}

function cliCredentialsAllowedForTarget(target) {
  const remote = target?.kind === 'remote';
  if (!remote && target?.kind !== 'local') return false;
  const id = remote ? target.instanceId : target.containerId;
  if (typeof id !== 'string' || !id.trim()) return false;
  const url = parseHttpUrl(target.url);
  return Boolean(url && (isAllowedLocalInstanceUrl(url.href) || (remote && url.protocol === 'https:')));
}

// The terminal, gateway and browser all use the same origin check. Snapshot
// the requested identity before the asynchronous secret-store read and verify
// the saved remote again afterwards. A URL edit cannot inherit the old login.
async function resolveInstanceCredentials(target, manager) {
  if (!cliCredentialsAllowedForTarget(target)) return null;
  const { kind, url } = target;
  const remote = kind === 'remote';
  const id = (remote ? target.instanceId : target.containerId).trim();
  if (!remote && !/^[a-f0-9]{1,128}$/i.test(id)) return null;

  let credentials = null;
  try {
    credentials = remote
      ? await manager.getRemoteInstanceCredentials(id)
      : await manager.getLocalInstanceCredentials(id);
  } catch (error) {
    if (['CREDENTIAL_STORAGE_UNAVAILABLE', 'CREDENTIALS_UNREADABLE'].includes(error?.code)) throw error;
  }
  const saved = remote ? await manager.getRemoteInstance(id) : null;
  if (kind !== target.kind || id !== (remote ? target.instanceId : target.containerId)?.trim() ||
      !isAllowedInstanceTabNavigationUrl({ kind, url }, target.url) ||
      (remote && (saved?.id !== id || !isAllowedInstanceTabNavigationUrl({ kind, url }, saved.url)))) {
    const error = new Error('This Instance URL changed. Open the Instance again.');
    error.code = 'INSTANCE_CHANGED';
    throw error;
  }
  return credentials;
}

function makeTabsSnapshot(tabs, activeTabId) {
  const source = tabs instanceof Map ? tabs.values() : [];
  return {
    tabs: Array.from(source, (tab) => {
      const safeTab = tab && typeof tab === 'object' ? tab : {};
      return {
        id: typeof safeTab.id === 'string' ? safeTab.id : '',
        kind: typeof safeTab.kind === 'string' ? safeTab.kind : '',
        title: typeof safeTab.title === 'string' ? safeTab.title : '',
        url: typeof safeTab.url === 'string' ? safeTab.url : '',
        containerId: typeof safeTab.containerId === 'string' ? safeTab.containerId : '',
        instanceId: typeof safeTab.instanceId === 'string' ? safeTab.instanceId : '',
        active: safeTab.id === activeTabId,
        loading: Boolean(safeTab.loading),
        canReload: Boolean(safeTab.canReload),
        color: normalizeInstanceColor(safeTab.color),
        icon: normalizeInstanceIcon(safeTab.icon),
        ...(normalizeInstanceFavicon(safeTab.favicon) ? { favicon: safeTab.favicon } : {}),
        ...(safeTab.detached === true ? { detached: true } : {}),
        hostAccess: safeTab.hostAccess && typeof safeTab.hostAccess === 'object'
          ? safeTab.hostAccess
          : { state: 'disconnected', connected: false }
      };
    }),
    activeTabId: typeof activeTabId === 'string' ? activeTabId : ''
  };
}

function reorderAttachedInstanceTabs(tabs, orderedIds) {
  if (!(tabs instanceof Map) || !Array.isArray(orderedIds)) return null;
  const attachedIds = Array.from(tabs, ([id, tab]) => tab?.detached === true ? null : id).filter(Boolean);
  if (
    orderedIds.length !== attachedIds.length ||
    new Set(orderedIds).size !== orderedIds.length ||
    orderedIds.some((id) => typeof id !== 'string' || !attachedIds.includes(id))
  ) {
    return null;
  }
  if (orderedIds.every((id, index) => id === attachedIds[index])) return tabs;

  let index = 0;
  const reordered = new Map();
  for (const [id, tab] of tabs) {
    if (tab?.detached === true) {
      reordered.set(id, tab);
      continue;
    }
    const nextId = orderedIds[index++];
    reordered.set(nextId, tabs.get(nextId));
  }
  return reordered;
}

function isInstanceTabReloadShortcut(input) {
  return input?.type === 'keyDown' && input.key === 'F5';
}

function instanceTabZoomDelta(input, platform = process.platform) {
  if (input?.type !== 'keyDown' || input.alt) return null;
  const modifier = platform === 'darwin'
    ? input.meta && !input.control
    : input.control && !input.meta;
  if (!modifier) return null;
  if (input.key === '+' || input.key === '=' || input.code === 'NumpadAdd') return 0.5;
  if (input.key === '-' || input.code === 'NumpadSubtract') return -0.5;
  if (input.key === '0' && !input.shift) return 0;
  return null;
}

function instanceTabShortcutTarget(input, tabs, activeTabId, platform = process.platform) {
  if (input?.type !== 'keyDown' || input.alt || typeof input.key !== 'string') return null;
  const cycle = input.key === 'Tab' && input.control && !input.meta;
  const numberModifier = platform === 'darwin'
    ? input.meta && !input.control
    : input.control && !input.meta;
  const digit = (typeof input.code === 'string' && input.code.match(/^Digit([1-9])$/)?.[1]) || input.key;
  const numbered = numberModifier && !input.shift && /^[1-9]$/.test(digit);
  if (!cycle && !numbered) return null;

  const ids = ['', ...Array.from(tabs.values()).filter((tab) => !tab.detached).map((tab) => tab.id)];
  if (ids.length === 1) return null;
  if (cycle) {
    const index = Math.max(0, ids.indexOf(activeTabId));
    return ids[(index + (input.shift ? -1 : 1) + ids.length) % ids.length];
  }
  return ids[Number(digit) - 1] ?? null;
}

function isInstanceTabVisible(tab, activeTabId, bounds) {
  return !!tab && !tab.browser.isDestroyed() && !(tab.loading && !tab.canReload) &&
    (tab.detached ? tab.detachedContentVisible !== false : tab.id === activeTabId && !!bounds);
}

// Native windows, detached headers and the embedded Instance can all
// produce key events. Resolve the sender to its currently visible tab before
// dispatch. Hidden pages must never redirect another window's input.
function instanceShortcutAction(surface, input, tabs, activeTabId, bounds, platform = process.platform) {
  const main = surface === 'main';
  const tab = tabs.get(main ? activeTabId : surface);
  const visible = isInstanceTabVisible(tab, activeTabId, bounds) && !(main && tab.detached);
  if (visible) {
    const delta = instanceTabZoomDelta(input, platform);
    if (delta !== null) return { type: 'zoom', tab, delta };
    if (isInstanceTabReloadShortcut(input)) return { type: 'reload', tab };
  }
  if ((main && !activeTabId) || (visible && !tab.detached)) {
    const id = instanceTabShortcutTarget(input, tabs, activeTabId, platform);
    if (id !== null) return { type: 'select', id };
  }
  return null;
}

module.exports = {
  normalizeInstanceColor,
  normalizeInstanceIcon,
  normalizeInstanceFavicon,
  normalizeHttpUrl,
  instanceUiSectionUrl,
  instanceUiSectionScript,
  isAllowedLocalInstanceUrl,
  isAllowedRemoteInstanceUrl,
  isAllowedInstanceTabNavigationUrl,
  makeTabKey,
  webUiLoginRequestForTarget,
  instanceLoginRedirectSucceeded,
  instanceTabLoginRecoveryTarget,
  cliCredentialsAllowedForTarget,
  resolveInstanceCredentials,
  makeTabsSnapshot,
  reorderAttachedInstanceTabs,
  isInstanceTabReloadShortcut,
  instanceTabZoomDelta,
  instanceTabShortcutTarget,
  isInstanceTabVisible,
  instanceShortcutAction
};
