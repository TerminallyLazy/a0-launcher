'use strict';

const net = require('node:net');
// Only for a single opted-in Remote Instance's credential-free health check.
// System webviews, login and gateway traffic keep their own TLS verification.

// The OpenSSL verification errors that mean "unknown issuer" and nothing else.
const NODE_UNKNOWN_ISSUER_ERRORS = new Set([
  'DEPTH_ZERO_SELF_SIGNED_CERT',
  'SELF_SIGNED_CERT_IN_CHAIN',
  'UNABLE_TO_GET_ISSUER_CERT',
  'UNABLE_TO_GET_ISSUER_CERT_LOCALLY',
  'UNABLE_TO_VERIFY_LEAF_SIGNATURE'
]);

function normalizeHostname(value) {
  return String(value || '')
    .trim()
    .toLowerCase()
    .replace(/^\[(.*)\]$/, '$1')
    .replace(/\.$/, '');
}

// Names are matched the way browsers do: subject alternative names only, and
// no partial wildcards such as "a0*.example.com".
function certificateFitsHost(certificate, hostname, now = new Date()) {
  const host = normalizeHostname(hostname);
  if (!certificate || !host) return false;
  const named = net.isIP(host)
    ? certificate.checkIP(host)
    : certificate.checkHost(host, { subject: 'never', partialWildcards: false });
  if (!named) return false;
  const time = now.getTime();
  return time >= Date.parse(certificate.validFrom) && time <= Date.parse(certificate.validTo);
}

// For a node:https request to an Instance that opted in. Such a request runs
// with rejectUnauthorized: false, and its socket is judged here instead.
function tlsSocketAcceptable(socket, hostname, now = new Date()) {
  if (socket?.authorized === true) return true;
  if (!NODE_UNKNOWN_ISSUER_ERRORS.has(String(socket?.authorizationError || ''))) return false;
  try {
    return certificateFitsHost(socket.getPeerX509Certificate?.(), hostname, now);
  } catch {
    return false;
  }
}

module.exports = { certificateFitsHost, normalizeHostname, tlsSocketAcceptable };
