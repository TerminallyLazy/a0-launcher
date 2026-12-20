'use strict';

const path = require('node:path');

function getUserDataPath() {
  // Rune selects one profile, including an existing pre-migration directory.
  // A standalone worker must never silently fall back to another profile.
  const root = process.env.A0_LAUNCHER_DATA_DIR;
  if (!root || !path.isAbsolute(root)) {
    throw new Error('A0_LAUNCHER_DATA_DIR must be an absolute path');
  }
  return root;
}

function unavailable() {
  return Object.assign(new Error('Secure credential storage is unavailable. Unlock your system credential store and try again.'), {
    code: 'CREDENTIAL_STORAGE_UNAVAILABLE'
  });
}

async function request(method, payload) {
  try {
    return await require('./native').request(method, payload);
  } catch {
    // The transport error can contain OS details. Never echo it or payload.
    throw unavailable();
  }
}

const credentialStore = {
  async read(id) {
    const result = await request('credentialRead', { id });
    if (result?.secret === null || typeof result?.secret === 'string') return result.secret;
    throw unavailable();
  },
  async write(id, secret) {
    if (process.platform === 'win32' && Buffer.byteLength(secret) > 2560) {
      throw Object.assign(new Error('This password exceeds the Windows Credential Manager limit of 2560 bytes.'), {
        code: 'INVALID_INSTANCE_CREDENTIALS'
      });
    }
    const result = await request('credentialWrite', { id, secret });
    if (result?.ok !== true) throw unavailable();
  },
  async delete(id) {
    const result = await request('credentialDelete', { id });
    if (result?.ok !== true) throw unavailable();
  }
};

module.exports = { getUserDataPath, credentialStore };
