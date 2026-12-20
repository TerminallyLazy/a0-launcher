# Integration and compatibility tests

## Contracts

- `service_ipc.rs` starts the actual Rust executable in private service mode with a disposable profile, synthetic data, empty executable search path and no desktop. Check the required startup frame, window authority, state responses and EOF shutdown.
- `reference/` holds the previous JavaScript service as a behavior reference for the port, isolated from production imports, bundles and update content. Its dependency tree is development-only. Never invoke the reference service on a real profile. Keep existing fixtures synthetic. Pass an explicit environment to Docker discovery fixtures so host endpoints cannot replace the test candidates.
- Test new behavior against Rust directly. For migration changes compare matching fixtures through both paths. Keep original semantics in the reference so that deviations remain visible. Its passing checks alone give no evidence that the installed Rust service works.
- `native/` exercises the real Rune tree through the test module in `src/main.rs`. Check pointer actions, accessible labels, editor privacy, compact layout, A0 Tag, tab mounting and drag gestures with synthetic data. `shell/instance_observer.js` is the production observer for web pages and gets its own browser-event checks.

## Verification

Run `cargo test --locked` and `npm test`. Use `npm run test:reference` for legacy fixture checks alone.

## Child DOX Index

- [Docker Manager baseline](reference/docker_manager/AGENTS.md)
- [Docker adapter baseline](reference/docker_adapter/AGENTS.md)
