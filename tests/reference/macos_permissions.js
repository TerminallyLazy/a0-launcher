const native = require('./native');

const systemPreferences = {
  isTrustedAccessibilityClient: (prompt) => native.request('accessibilityTrusted', { prompt: prompt === true }),
  getMediaAccessStatus: (type) => type === 'microphone' ? native.request('microphoneStatus') : 'unknown',
  askForMediaAccess: (type) => type === 'microphone' ? native.request('requestMicrophone') : false
};

function macAccessibilityPermissionMessage({ isPackaged = true } = {}) {
  return isPackaged
    ? 'Allow Agent Zero Launcher in macOS Accessibility settings.'
    : 'Allow a0-launcher (the Rune development build) in macOS Accessibility settings.';
}

function macScreenRecordingPermissionMessage({ isPackaged = true } = {}) {
  return isPackaged
    ? 'Allow Agent Zero Launcher in macOS Screen Recording settings.'
    : 'Allow a0-launcher (the Rune development build) in macOS Screen Recording settings.';
}

function macMicrophonePermissionMessage({ isPackaged = true } = {}) {
  return isPackaged
    ? 'Allow Agent Zero Launcher in macOS Microphone settings, then restart Launcher.'
    : 'Allow a0-launcher (the Rune development build) in macOS Microphone settings, then restart Launcher.';
}

function localizeMacPermissionStatus(status = {}, { isPackaged = true } = {}) {
  const setup = status?.gateway?.status?.computer_use?.setup;
  const state = String(setup?.state || '').trim().toLowerCase();
  const message = state === 'accessibility_required'
    ? macAccessibilityPermissionMessage({ isPackaged })
    : state === 'screen_recording_required'
      ? macScreenRecordingPermissionMessage({ isPackaged })
      : '';
  if (!message) return status;
  return {
    ...status,
    gateway: {
      ...status.gateway,
      status: {
        ...status.gateway.status,
        computer_use: {
          ...status.gateway.status.computer_use,
          setup: {
            ...setup,
            message
          }
        }
      }
    }
  };
}

async function ensureMacAccessibilityPermission(systemPreferences, {
  prompt = false,
  timeoutMs = 120000,
  pollIntervalMs = 500,
  wait = (delay) => new Promise((resolve) => setTimeout(resolve, delay)),
  onPrompt = () => {}
} = {}) {
  const trusted = async (shouldPrompt) => {
    try {
      return await systemPreferences?.isTrustedAccessibilityClient?.(shouldPrompt) === true;
    } catch {
      return false;
    }
  };
  if (await trusted(false)) return { granted: true, prompted: false };
  if (!prompt) return { granted: false, prompted: false };

  onPrompt();
  if (await trusted(true)) return { granted: true, prompted: true };
  const deadline = Date.now() + Math.max(0, Number(timeoutMs) || 0);
  while (Date.now() < deadline) {
    await wait(Math.max(10, Number(pollIntervalMs) || 500));
    if (await trusted(false)) return { granted: true, prompted: true };
  }
  return { granted: false, prompted: true };
}

async function ensureMacMicrophonePermission(systemPreferences, { prompt = false } = {}) {
  const status = async () => {
    try {
      return String(await systemPreferences?.getMediaAccessStatus?.('microphone') || 'unknown');
    } catch {
      return 'unknown';
    }
  };
  const initial = await status();
  if (initial === 'granted') return { granted: true, prompted: false };
  if (!prompt || initial !== 'not-determined') return { granted: false, prompted: false };
  try {
    const granted = await systemPreferences?.askForMediaAccess?.('microphone');
    return { granted: granted === true || await status() === 'granted', prompted: true };
  } catch {
    return { granted: false, prompted: true };
  }
}

module.exports = {
  systemPreferences,
  ensureMacAccessibilityPermission,
  ensureMacMicrophonePermission,
  localizeMacPermissionStatus,
  macAccessibilityPermissionMessage,
  macMicrophonePermissionMessage,
  macScreenRecordingPermissionMessage
};
