"use strict";

const assert = require("node:assert/strict");
const { createHash } = require("node:crypto");
const { test } = require("node:test");
const { releaseTeam, signatureRequirement } = require("./macos-release");

const team = "TEST123456";
const signed = {
  APPLE_SIGN_IDENTITY: "F".repeat(40),
  APPLE_NOTARY_PROFILE: "fixture",
  A0_MAC_TEAM_SHA256: createHash("sha256").update(team).digest("hex")
};

test("a macOS release needs all signing settings or explicit manual installation", () => {
  assert.equal(releaseTeam(signed), signed.A0_MAC_TEAM_SHA256);
  assert.equal(releaseTeam({ SKIP_SIGNING: "1" }), null);
  assert.throws(() => releaseTeam({}), /signing settings/);
  for (const key of Object.keys(signed)) {
    assert.throws(() => releaseTeam({ ...signed, [key]: "" }), /signing settings/);
    assert.throws(() => releaseTeam({ SKIP_SIGNING: "1", [key]: signed[key] }), /signing settings/);
  }
  assert.throws(() => releaseTeam({ ...signed, APPLE_SIGN_IDENTITY: "-" }), /signing settings/);
});

test("macOS release checks require the configured team and a notarized Developer ID app", () => {
  const digest = releaseTeam(signed);
  const manual = "Signature=adhoc\nTeamIdentifier=not set\n";
  const details = "TeamIdentifier=" + team + "\n";
  assert.equal(signatureRequirement(manual, null), 'identifier "ai.agent0.launcher"');
  assert.throws(() => signatureRequirement(details, null), /ad hoc/);
  assert.throws(() => signatureRequirement(manual, digest), /signing team/);
  assert.throws(() => signatureRequirement("TeamIdentifier=OTHER12345", digest), /signing team/);
  const requirement = signatureRequirement(details, digest);
  assert.ok(requirement.includes('anchor apple generic and identifier "ai.agent0.launcher"'));
  assert.ok(requirement.includes("certificate leaf[field.1.2.840.113635.100.6.1.13] exists"));
  assert.ok(requirement.endsWith("and notarized"));
});
