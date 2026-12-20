(async () => {
  const sessionKey = '__a0TagMicrophoneSessionV1';
  globalThis[sessionKey]?.cancel?.();
  // Closing the palette while the plugin loads must not start recording.
  const loading = globalThis[sessionKey] = { id: "__SESSION__", cancel() { this.cancelled = true; } };
  let store;
  try {
    ({ store } = await import('/plugins/_whisper_stt/webui/whisper-stt-store.js'));
    if (loading.cancelled) return { cancelled: true };
    await store.ensureStatusLoaded({ force: true, suppressError: false });
    if (loading.cancelled) return { cancelled: true };
  } finally {
    if (globalThis[sessionKey] === loading) delete globalThis[sessionKey];
  }
  if (!store.enabled) {
    globalThis.justToast?.('Whisper STT is disabled.', 'info');
    return { error: 'Whisper STT is disabled.' };
  }
  return await new Promise(async (resolve) => {
    let settled = false;
    let timer = null;
    const previousToastFetchError = globalThis.toastFetchError;
    const finish = (payload) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (globalThis.toastFetchError === captureToast) {
        globalThis.toastFetchError = previousToastFetchError;
      }
      delete globalThis[sessionKey];
      try { store.stop(); } catch { /* Already stopped. */ }
      resolve(payload);
    };
    const captureToast = (title, error) => {
      previousToastFetchError?.(title, error);
      finish({ error: String(error?.message || error || title || 'Transcription error').slice(0, 512) });
    };
    globalThis.toastFetchError = captureToast;
    globalThis[sessionKey] = { id: "__SESSION__", cancel: () => finish({ cancelled: true }) };
    timer = setTimeout(
      () => finish({ error: 'No speech was detected before the microphone timed out.' }),
      300000
    );
    try {
      await store.handleMicrophoneClick(async (text, options) => {
        const transcript = Array.from(String(text || '').trim()).slice(0, 2048).join('');
        finish({ text: transcript, sendImmediately: options?.sendImmediately === true });
      });
      if (settled) {
        if (!globalThis[sessionKey]) store.stop();
        return;
      }
      if (!store.microphoneInput || store.micStatus === 'activating') {
        finish({ error: 'Failed to access the microphone. Please check browser permissions.' });
        return;
      }
      const input = store.microphoneInput;
      const process = input.process.bind(input);
      input.process = async () => {
        await process();
        if (!settled) finish({ error: 'No speech was transcribed.' });
      };
    } catch (error) {
      finish({ error: String(error?.message || error || 'Transcription error').slice(0, 512) });
    }
  });
})()
