// Injected only into the two trusted Launcher documents. Instance and A0 Tag
// views have independent navigation handlers and never receive this function.
(function installLauncher(config) {
  'use strict';
  const { platform, arch, token, url } = config;
  if (window !== window.top || location.href.split('#')[0] !== url) return;
  const send = window.ipc.postMessage.bind(window.ipc);
  const stringify = JSON.stringify;
  const listeners = new Map();
  const pending = new Map();
  // Reloads and repeated detaches reuse a window name. Randomize the
  // request space so late replies from a previous document cannot settle
  // unrelated calls, even if an old native picker closes after a reload.
  const seed = window.crypto.getRandomValues(new Uint32Array(2));
  let sequence = seed[0] * 0x100000 + (seed[1] & 0xfffff);

  function expose(name, value) {
    Object.defineProperty(window, name, { value: Object.freeze(value) });
  }

  function on(name, listener) {
    if (!listeners.has(name)) listeners.set(name, new Set());
    listeners.get(name).add(listener);
  }

  function off(name, listener) {
    listeners.get(name)?.delete(listener);
  }

  function invoke(action, payload) {
    if (pending.size >= 256) return Promise.reject(new Error('Too many pending requests.'));
    const id = ++sequence;
    return new Promise((resolve, reject) => {
      pending.set(id, { resolve, reject });
      try { send(stringify({ token, id, action, payload })); }
      catch (error) { pending.delete(id); reject(error); }
    });
  }

  if (config.smoke) expose('__a0Smoke', payload => invoke('smoke.report', payload));

  expose('__a0Receive', (message) => {
    if (message.type === 'reply') {
      const call = pending.get(message.id);
      if (!call) return;
      pending.delete(message.id);
      if (message.error) call.reject(new Error(message.error));
      else call.resolve(message.payload);
    } else if (message.type === 'event') {
      for (const listener of listeners.get(message.action) || []) listener(null, message.payload);
    }
  });

  const detachedId = new URLSearchParams(location.search).get('tabId');
  if (!detachedId) {
    window.addEventListener('dm:project-dirty', ({ detail }) => {
      if (typeof detail === 'boolean') {
        void invoke('developer-project-dirty', detail).catch(() => {});
      }
    });
  }
  let tabs = [];
  let visible = !!detachedId;
  function rememberTabs(snapshot) {
    if (Array.isArray(snapshot?.tabs)) tabs = snapshot.tabs;
    return snapshot;
  }
  on('docker-manager:instanceTabs', (_, snapshot) => rememberTabs(snapshot));
  window.addEventListener('keydown', (event) => {
    if (!event.isTrusted || event.altKey || event.isComposing || event.defaultPrevented) return;
    if (!detachedId && (document.getElementById('dmConfirmDialog') ||
      document.querySelector?.(".dm-dialog-backdrop, dialog[open], [aria-modal='true']"))) return;
    const { key, code, ctrlKey: control, metaKey: meta, shiftKey: shift } = event;
    const tab = tabs.find(t => detachedId ? t.id === detachedId : t.active && !t.detached);
    const command = platform === 'darwin' ? meta && !control : control && !meta;
    const count = tabs.filter(t => !t.detached).length;
    const digit = /^Digit([1-9])$/.exec(code)?.[1] || key;
    const select = !detachedId && count > 0 && (!tab || visible) &&
      ((control && !meta && key === 'Tab') ||
       (command && !shift && /^[1-9]$/.test(digit) && Number(digit) <= count + 1));
    const zoom = command && (['+', '=', '-'].includes(key) || (!shift && key === '0') ||
      ['NumpadAdd', 'NumpadSubtract'].includes(code));
    if (!select && !(visible && tab?.canReload && (key === 'F5' || zoom))) return;
    event.preventDefault();
    void invoke('launcher-shortcut', { type: 'keyDown', key, code, control, meta, shift });
  }, true);

  // Store listener references for cleanup
  let statusListener = null;
  let errorListener = null;
  let launcherUpdateListener = null;
  let launcherUpdateStatusListener = null;
  let launcherOpeningAppListener = null;

  const metadata = {
    onStatusUpdate: (callback) => {
      // Remove existing listener before adding new one
      if (statusListener) {
        off('update-status', statusListener);
      }
      statusListener = (_event, message) => callback(message);
      on('update-status', statusListener);
    },
    onError: (callback) => {
      // Remove existing listener before adding new one
      if (errorListener) {
        off('update-error', errorListener);
      }
      errorListener = (_event, message) => callback(message);
      on('update-error', errorListener);
    },
    removeAllListeners: () => {
      if (statusListener) {
        off('update-status', statusListener);
        statusListener = null;
      }
      if (errorListener) {
        off('update-error', errorListener);
        errorListener = null;
      }
      if (launcherUpdateListener) {
        off('launcher-update-available', launcherUpdateListener);
        launcherUpdateListener = null;
      }
      if (launcherUpdateStatusListener) {
        off('launcher-update-status', launcherUpdateStatusListener);
        launcherUpdateStatusListener = null;
      }
      if (launcherOpeningAppListener) {
        off('launcher-opening-app', launcherOpeningAppListener);
        launcherOpeningAppListener = null;
      }
    },
    getAppVersion: () => invoke('get-app-version'),
    getLauncherUpdateStatus: () => invoke('get-launcher-update-status'),
    getContentVersion: () => invoke('get-content-version'),
    getShellIconDataUrl: () => invoke('get-shell-icon-data-url'),
    onLauncherUpdateAvailable: (callback) => {
      if (launcherUpdateListener) {
        off('launcher-update-available', launcherUpdateListener);
      }
      launcherUpdateListener = (_event, info) => callback(info);
      on('launcher-update-available', launcherUpdateListener);
    },
    onLauncherUpdateStatus: (callback) => {
      if (launcherUpdateStatusListener) {
        off('launcher-update-status', launcherUpdateStatusListener);
      }
      launcherUpdateStatusListener = (_event, info) => callback(info);
      on('launcher-update-status', launcherUpdateStatusListener);
    },
    onLauncherOpeningApp: (callback) => {
      if (launcherOpeningAppListener) {
        off('launcher-opening-app', launcherOpeningAppListener);
      }
      launcherOpeningAppListener = (_event) => callback();
      on('launcher-opening-app', launcherOpeningAppListener);
    },
    checkLauncherUpdate: () => invoke('check-launcher-update'),
    beginLauncherUpdate: () => invoke('begin-launcher-update'),
    downloadLauncherUpdate: () => invoke('download-launcher-update'),
    installLauncherUpdate: () => invoke('install-launcher-update'),
    debugLauncherReinstall: (version = '') => invoke('launcher-debug-reinstall', { version }),
    continueAfterLauncherUpdate: () => invoke('continue-after-launcher-update')
  };
  if (!detachedId) {
    // One-way presentation state for Rune. Never allocate a pending worker
    // request for a dashboard paint or expose the raw transport to the page.
    metadata.nativeInstanceTools = true;
    metadata.presentDashboard = payload => {
      const frame = stringify({ token, id: ++sequence, action: 'dashboard.present', payload });
      if (frame.length <= 1024) send(frame);
    };
  }
  // Releases before the Rune port used this name for the same public metadata.
  expose('launcherAPI', metadata);
  expose('electronAPI', metadata);

  on('launcher-update-status', (_event, payload) => {
    window.dispatchEvent(new CustomEvent('launcher-update-status', {
      detail: payload
    }));
  });

  const launcherUpdaterDebugAPI = {
    platform: platform,
    arch: arch,
    checkForUpdates: () => invoke('check-launcher-update'),
    downloadUpdate: () => invoke('download-launcher-update'),
    installUpdate: () => invoke('install-launcher-update'),
    debugReinstall: (version = '') => invoke('launcher-debug-reinstall', { version })
  };

  expose('space', launcherUpdaterDebugAPI);
  expose('launcherUpdater', launcherUpdaterDebugAPI);

  expose('dockerManagerAPI', {
    getState: () => invoke('docker-manager:getState'),
    refresh: (options = {}) => {
      const opts = options && typeof options === 'object' ? options : {};
      return invoke('docker-manager:refresh', { forceRefresh: opts.forceRefresh !== false });
    },
    installOrSync: (tag, options) => {
      const opts = options && typeof options === 'object' ? options : {};
      return invoke('docker-manager:install', {
        tag,
        operationType: typeof opts.operationType === 'string' ? opts.operationType : '',
        presentation: typeof opts.presentation === 'string' ? opts.presentation : ''
      });
    },
    removeInstalledImage: (tag) => invoke('docker-manager:removeInstalledImage', { tag }),
    startActive: () => invoke('docker-manager:startActive'),
    startLocalInstance: (containerId) => invoke('docker-manager:startLocalInstance', { containerId }),
    restartLocalInstance: (containerId) => invoke('docker-manager:restartLocalInstance', { containerId }),
    cloneLocalInstance: (containerId, options) => {
      const opts = options && typeof options === 'object' ? options : {};
      const hasWorkspaceCategories = Object.prototype.hasOwnProperty.call(opts, 'workspaceCategories');
      return invoke('docker-manager:cloneLocalInstance', {
        containerId,
        workspaceCategories: hasWorkspaceCategories && (
          Array.isArray(opts.workspaceCategories) ||
          (opts.workspaceCategories && typeof opts.workspaceCategories === 'object')
        )
          ? opts.workspaceCategories
          : null
      });
    },
    openLocalInstanceStorageFolder: (containerId) =>
      invoke('docker-manager:openLocalInstanceStorageFolder', { containerId }),
    backupLocalInstance: (containerId) =>
      invoke('docker-manager:backupLocalInstance', { containerId }),
    restoreLocalInstance: (containerId) =>
      invoke('docker-manager:restoreLocalInstance', { containerId }),
    migrateLocalInstanceStorage: (containerId, options) => {
      const opts = options && typeof options === 'object' ? options : {};
      return invoke('docker-manager:migrateLocalInstanceStorage', {
        containerId,
        storageMode: typeof opts.storageMode === 'string' ? opts.storageMode : '',
        hostRoot: typeof opts.hostRoot === 'string' ? opts.hostRoot : '',
        hostPathMode: typeof opts.hostPathMode === 'string' ? opts.hostPathMode : '',
        volumeName: typeof opts.volumeName === 'string' ? opts.volumeName : ''
      });
    },
    stopActive: () => invoke('docker-manager:stopActive'),
    stopLocalInstance: (containerId) => invoke('docker-manager:stopLocalInstance', { containerId }),
    setRetentionPolicy: (keepCount) => invoke('docker-manager:setRetentionPolicy', { keepCount }),
    setPortPreferences: (prefs) => {
      const p = prefs && typeof prefs === 'object' ? prefs : {};
      return invoke('docker-manager:setPortPreferences', { ui: p.ui, ssh: p.ssh });
    },
    setStoragePreferences: (prefs) => {
      const p = prefs && typeof prefs === 'object' ? prefs : {};
      return invoke('docker-manager:setStoragePreferences', {
        mode: typeof p.mode === 'string' ? p.mode : '',
        hostRoot: typeof p.hostRoot === 'string' ? p.hostRoot : '',
        hostPathMode: typeof p.hostPathMode === 'string' ? p.hostPathMode : '',
        volumePrefix: typeof p.volumePrefix === 'string' ? p.volumePrefix : ''
      });
    },
    setInstanceDefaults: (defaults) => {
      const d = defaults && typeof defaults === 'object' ? defaults : {};
      return invoke('docker-manager:setInstanceDefaults', {
        models: d.models && typeof d.models === 'object' ? d.models : {}
      });
    },
    setHostAccessSettings: (settings) => {
      const value = settings && typeof settings === 'object' ? settings : {};
      return invoke('docker-manager:setHostAccessSettings', {
        onboardingComplete: value.onboardingComplete === true,
        defaults: value.defaults && typeof value.defaults === 'object' ? value.defaults : {}
      });
    },
    saveSettings: (settings) => {
      const value = settings && typeof settings === 'object' ? settings : {};
      const ports = value.portPreferences && typeof value.portPreferences === 'object' ? value.portPreferences : {};
      const storage = value.storagePreferences && typeof value.storagePreferences === 'object' ? value.storagePreferences : {};
      const defaults = value.instanceDefaults && typeof value.instanceDefaults === 'object' ? value.instanceDefaults : {};
      const hostAccess = value.hostAccess && typeof value.hostAccess === 'object' ? value.hostAccess : {};
      const a0Tag = value.a0Tag && typeof value.a0Tag === 'object' ? value.a0Tag : {};
      return invoke('docker-manager:setSettings', {
        portPreferences: { ui: ports.ui, ssh: ports.ssh },
        storagePreferences: {
          mode: typeof storage.mode === 'string' ? storage.mode : '',
          hostRoot: typeof storage.hostRoot === 'string' ? storage.hostRoot : '',
          hostPathMode: typeof storage.hostPathMode === 'string' ? storage.hostPathMode : '',
          volumePrefix: typeof storage.volumePrefix === 'string' ? storage.volumePrefix : ''
        },
        instanceDefaults: {
          models: defaults.models && typeof defaults.models === 'object' ? defaults.models : {}
        },
        hostAccess: {
          onboardingComplete: hostAccess.onboardingComplete === true,
          defaults: hostAccess.defaults && typeof hostAccess.defaults === 'object' ? hostAccess.defaults : {}
        },
        a0Tag: {
          version: 1,
          enabled: a0Tag.enabled === true,
          instanceKey: typeof a0Tag.instanceKey === 'string' ? a0Tag.instanceKey : '',
          defaultProfile: typeof a0Tag.defaultProfile === 'string' ? a0Tag.defaultProfile : ''
        }
      });
    },
    getA0TagProfiles: (instanceKey) => invoke('docker-manager:getA0TagProfiles', {
      instanceKey: typeof instanceKey === 'string' ? instanceKey : ''
    }),
    setInstanceHostAccess: (target, config) => {
      const value = target && typeof target === 'object' ? target : {};
      const settings = config && typeof config === 'object' ? config : {};
      return invoke('docker-manager:setInstanceHostAccess', {
        tabId: typeof value.tabId === 'string' ? value.tabId : '',
        kind: typeof value.kind === 'string' ? value.kind : '',
        id: typeof value.id === 'string' ? value.id : '',
        config: settings
      });
    },
    chooseHostAccessFolder: (defaultPath = '') => invoke('docker-manager:chooseHostAccessFolder', {
      defaultPath: typeof defaultPath === 'string' ? defaultPath : ''
    }),
    retryHostGateway: (tabId) => invoke('docker-manager:retryHostGateway', { tabId }),
    hostGatewayCommand: (tabId, action, options) => {
      const value = options && typeof options === 'object' ? options : {};
      return invoke('docker-manager:hostGatewayCommand', {
        tabId,
        action,
        prompt: value.prompt === true
      });
    },
    provisionRuntime: () => invoke('docker-manager:provisionRuntime'),
    beginLocalSetup: () => invoke('docker-manager:beginLocalSetup'),
    selectRuntimeEndpoint: (id) => invoke('docker-manager:selectRuntimeEndpoint', {
      id: typeof id === 'string' ? id : ''
    }),
    addRemoteInstance: (remote) => {
      const r = remote && typeof remote === 'object' ? remote : {};
      return invoke('docker-manager:addRemoteInstance', {
        name: typeof r.name === 'string' ? r.name : '',
        url: typeof r.url === 'string' ? r.url : '',
        allowUntrustedCertificate: r.allowUntrustedCertificate === true
      });
    },
    deleteRemoteInstance: (id) => invoke('docker-manager:deleteRemoteInstance', { id }),
    renameRemoteInstance: (id, name) => invoke('docker-manager:renameRemoteInstance', { id, name }),
    updateRemoteInstance: (id, patch) => {
      const value = patch && typeof patch === 'object' ? patch : {};
      const body = { id };
      if (typeof value.name === 'string') body.name = value.name;
      if (typeof value.url === 'string') body.url = value.url;
      if (typeof value.allowUntrustedCertificate === 'boolean') {
        body.allowUntrustedCertificate = value.allowUntrustedCertificate;
      }
      return invoke('docker-manager:updateRemoteInstance', body);
    },
    renameLocalInstance: (containerId, name) => invoke('docker-manager:renameLocalInstance', { containerId, name }),
    chooseInstanceIcon: () => invoke('docker-manager:chooseInstanceIcon'),
    setRemoteInstanceAppearance: (id, appearance) => {
      const value = appearance && typeof appearance === 'object' ? appearance : {};
      return invoke('docker-manager:setRemoteInstanceAppearance', {
        id,
        color: typeof value.color === 'string' ? value.color : '',
        icon: typeof value.icon === 'string' ? value.icon : ''
      });
    },
    setLocalInstanceAppearance: (containerId, appearance) => {
      const value = appearance && typeof appearance === 'object' ? appearance : {};
      return invoke('docker-manager:setLocalInstanceAppearance', {
        containerId,
        color: typeof value.color === 'string' ? value.color : '',
        icon: typeof value.icon === 'string' ? value.icon : ''
      });
    },
    setRemoteInstanceColor: (id, color) => invoke('docker-manager:setRemoteInstanceAppearance', { id, color }),
    setLocalInstanceColor: (containerId, color) => invoke('docker-manager:setLocalInstanceAppearance', { containerId, color }),
    setLocalInstanceCredentials: (containerId, credentials) => {
      const c = credentials && typeof credentials === 'object' ? credentials : {};
      return invoke('docker-manager:setLocalInstanceCredentials', {
        containerId,
        credentials: {
          username: typeof c.username === 'string' ? c.username : '',
          password: typeof c.password === 'string' ? c.password : ''
        }
      });
    },
    clearLocalInstanceCredentials: (containerId) =>
      invoke('docker-manager:clearLocalInstanceCredentials', { containerId }),
    setRemoteInstanceCredentials: (id, credentials) => {
      const c = credentials && typeof credentials === 'object' ? credentials : {};
      return invoke('docker-manager:setRemoteInstanceCredentials', {
        id,
        credentials: {
          username: typeof c.username === 'string' ? c.username : '',
          password: typeof c.password === 'string' ? c.password : ''
        }
      });
    },
    clearRemoteInstanceCredentials: (id) =>
      invoke('docker-manager:clearRemoteInstanceCredentials', { id }),
    deleteLocalInstance: (containerId, options = {}) => {
      const opts = options && typeof options === 'object' ? options : {};
      return invoke('docker-manager:deleteLocalInstance', {
        containerId,
        removeStorage: opts.removeStorage === true
      });
    },
    deleteRetainedInstance: (containerId) =>
      invoke('docker-manager:deleteRetainedInstance', { containerId }),
    updateToLatest: (dataLossAck) => invoke('docker-manager:updateToLatest', { dataLossAck }),
    activateTag: (tag, dataLossAck, options) => {
      const opts = options && typeof options === 'object' ? options : {};
      return invoke('docker-manager:activate', {
        tag,
        dataLossAck,
        imageRef: typeof opts.imageRef === 'string' ? opts.imageRef : '',
        instanceName: typeof opts.instanceName === 'string' ? opts.instanceName : '',
        portMappings: typeof opts.portMappings === 'string' ? opts.portMappings : '',
        envText: typeof opts.envText === 'string' ? opts.envText : '',
        storageMode: typeof opts.storageMode === 'string' ? opts.storageMode : '',
        hostRoot: typeof opts.hostRoot === 'string' ? opts.hostRoot : '',
        hostPathMode: typeof opts.hostPathMode === 'string' ? opts.hostPathMode : '',
        volumeName: typeof opts.volumeName === 'string' ? opts.volumeName : '',
        credentials: opts.credentials && typeof opts.credentials === 'object'
          ? {
              username: typeof opts.credentials.username === 'string' ? opts.credentials.username : '',
              password: typeof opts.credentials.password === 'string' ? opts.credentials.password : '',
              remember: opts.credentials.remember === true
            }
          : null,
        hostAccess: opts.hostAccess && typeof opts.hostAccess === 'object' ? opts.hostAccess : null
      });
    },
    runCustomImage: (options) => {
      const opts = options && typeof options === 'object' ? options : {};
      return invoke('docker-manager:runCustomImage', {
        image: typeof opts.image === 'string' ? opts.image : '',
        tag: typeof opts.tag === 'string' ? opts.tag : '',
        instanceName: typeof opts.instanceName === 'string' ? opts.instanceName : '',
        portMappings: typeof opts.portMappings === 'string' ? opts.portMappings : '',
        envText: typeof opts.envText === 'string' ? opts.envText : '',
        mountsText: typeof opts.mountsText === 'string' ? opts.mountsText : '',
        storageMode: typeof opts.storageMode === 'string' ? opts.storageMode : '',
        hostRoot: typeof opts.hostRoot === 'string' ? opts.hostRoot : '',
        hostPathMode: typeof opts.hostPathMode === 'string' ? opts.hostPathMode : '',
        volumeName: typeof opts.volumeName === 'string' ? opts.volumeName : '',
        pull: opts.pull !== false
      });
    },
    openDeveloperProject: (mode = 'folder') => invoke('docker-manager:openDeveloperProject', {
      mode: mode === 'file' ? 'file' : 'folder'
    }),
    saveDeveloperProjectFile: (options) => {
      const opts = options && typeof options === 'object' ? options : {};
      return invoke('docker-manager:saveDeveloperProjectFile', {
        projectToken: typeof opts.projectToken === 'string' ? opts.projectToken : '',
        fileName: typeof opts.fileName === 'string' ? opts.fileName : '',
        content: typeof opts.content === 'string' ? opts.content : ''
      });
    },
    exportDeveloperFile: (options) => {
      const opts = options && typeof options === 'object' ? options : {};
      return invoke('docker-manager:exportDeveloperFile', {
        fileName: typeof opts.fileName === 'string' ? opts.fileName : '',
        content: typeof opts.content === 'string' ? opts.content : ''
      });
    },
    inspectDeveloperProject: (options) => {
      const opts = options && typeof options === 'object' ? options : {};
      return invoke('docker-manager:inspectDeveloperProject', {
        projectToken: typeof opts.projectToken === 'string' ? opts.projectToken : '',
        fileName: typeof opts.fileName === 'string' ? opts.fileName : '',
        action: typeof opts.action === 'string' ? opts.action : ''
      });
    },
    runDeveloperProject: (options) => {
      const opts = options && typeof options === 'object' ? options : {};
      return invoke('docker-manager:runDeveloperProject', {
        projectToken: typeof opts.projectToken === 'string' ? opts.projectToken : '',
        fileName: typeof opts.fileName === 'string' ? opts.fileName : '',
        action: typeof opts.action === 'string' ? opts.action : '',
        imageTag: typeof opts.imageTag === 'string' ? opts.imageTag : ''
      });
    },
    activateRetainedInstance: (containerId, dataLossAck) =>
      invoke('docker-manager:activateRetainedInstance', { containerId, dataLossAck }),
    cancel: (opId) => invoke('docker-manager:cancel', { opId }),
    getInventory: () => invoke('docker-manager:getInventory'),
    getLocalInstanceLogs: (containerId, options = {}) => {
      const opts = options && typeof options === 'object' ? options : {};
      return invoke('docker-manager:getLocalInstanceLogs', {
        containerId,
        maxLines: opts.maxLines
      });
    },
    removeVolume: (volumeName) => invoke('docker-manager:removeVolume', { volumeName }),
    pruneVolumes: () => invoke('docker-manager:pruneVolumes'),
    installDocker: () => invoke('docker-manager:installDocker'),
    openUi: () => invoke('docker-manager:openUi'),
    openContainerUi: (containerId) => invoke('docker-manager:openContainerUi', { containerId }),
    openRemoteInstance: (id) => invoke('docker-manager:openRemoteInstance', { id }),
    openHomepage: () => invoke('docker-manager:openHomepage'),
    openResourceLink: (id) => invoke('docker-manager:openResourceLink', {
      id: typeof id === 'string' ? id : ''
    }),
    openCliTerminal: (target) => {
      const t = target && typeof target === 'object' ? target : { host: target };
      return invoke('docker-manager:openCliTerminal', {
        kind: typeof t.kind === 'string' ? t.kind : '',
        host: typeof t.host === 'string' ? t.host : '',
        containerId: typeof t.containerId === 'string' ? t.containerId : '',
        instanceId: typeof t.instanceId === 'string' ? t.instanceId : ''
      });
    },
    installCli: () => invoke('docker-manager:installCli'),
    openDockerLoginTerminal: () => invoke('docker-manager:openDockerLoginTerminal'),
    getInstanceTabs: () => invoke('docker-manager:getInstanceTabs').then(rememberTabs),
    openInstanceUi: (target) => {
      const t = target && typeof target === 'object' ? target : {};
      return invoke('docker-manager:openInstanceUi', {
        kind: typeof t.kind === 'string' ? t.kind : '',
        containerId: typeof t.containerId === 'string' ? t.containerId : '',
        instanceId: typeof t.instanceId === 'string' ? t.instanceId : '',
        title: typeof t.title === 'string' ? t.title : '',
        color: typeof t.color === 'string' ? t.color : '',
        icon: typeof t.icon === 'string' ? t.icon : '',
        section: typeof t.section === 'string' ? t.section : ''
      });
    },
    selectInstanceHome: () => invoke('docker-manager:selectInstanceHome'),
    selectInstanceTab: (id) => invoke('docker-manager:selectInstanceTab', { id }),
    reorderInstanceTabs: (ids) => invoke('docker-manager:reorderInstanceTabs', {
      ids: Array.isArray(ids) ? ids.filter((id) => typeof id === 'string') : []
    }),
    closeInstanceTab: (id) => invoke('docker-manager:closeInstanceTab', { id }),
    reloadInstanceTab: (id) => invoke('docker-manager:reloadInstanceTab', { id }),
    detachInstanceTab: (id) => invoke('docker-manager:detachInstanceTab', { id }),
    reattachInstanceTab: (id) => invoke('docker-manager:reattachInstanceTab', { id }),
    setDetachedInstanceContentVisible: (id, show) => {
      if (id === detachedId) visible = show !== false;
      return invoke('docker-manager:setDetachedInstanceContentVisible', { id, visible: show !== false });
    },
    setInstanceTabBounds: (bounds) => {
      const b = bounds && typeof bounds === 'object' ? bounds : {};
      visible = b.width >= 80 && b.height >= 80;
      return invoke('docker-manager:setInstanceTabBounds', {
        x: b.x,
        y: b.y,
        width: b.width,
        height: b.height
      });
    },
    onInstanceTabsChange: (callback) => {
      if (typeof callback !== 'function') return () => {};
      const listener = (_event, snapshot) => callback(snapshot);
      on('docker-manager:instanceTabs', listener);
      return () => off('docker-manager:instanceTabs', listener);
    },
    onStateChange: (callback) => {
      if (typeof callback !== 'function') return () => {};
      const listener = (_event, state) => callback(state);
      on('docker-manager:state', listener);
      return () => off('docker-manager:state', listener);
    },
    onProgress: (callback) => {
      if (typeof callback !== 'function') return () => {};
      const listener = (_event, progress) => callback(progress);
      on('docker-manager:progress', listener);
      return () => off('docker-manager:progress', listener);
    }
  });
})
