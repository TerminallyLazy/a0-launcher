# Integration and compatibility tests

## Contracts

- `service_ipc.rs` starts the actual Rust executable in private service mode with a disposable profile, synthetic data, empty executable search path and no desktop. Check the required startup frame, window authority, state responses and EOF shutdown.
- `reference/` holds the previous JavaScript service as a behavior reference for the port, isolated from production imports, bundles and update content. Its dependency tree is development-only. Never invoke the reference service on a real profile. Keep existing fixtures synthetic.
- Test new behavior against Rust directly. For migration changes compare matching fixtures through both paths. Keep original semantics in the reference so that deviations remain visible. Its passing checks alone give no evidence that the installed Rust service works.
- The live desktop uses `shell/preload.js`, `shell/instance_observer.js` and `shell/a0_tag_overlay.*`. Tests of those assets must reference the files used by the host.

## Verification

Run `cargo test --locked` and `npm test`. Use `npm run test:reference` for legacy fixture checks alone.

## Child DOX Index

- [Docker Manager baseline](reference/docker_manager/AGENTS.md)
- [Docker adapter baseline](reference/docker_adapter/AGENTS.md)
