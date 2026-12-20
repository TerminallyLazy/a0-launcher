# Integration and compatibility tests

## Contracts

- `service_ipc.rs` starts the actual Rust executable in private service mode with a disposable profile, synthetic data, empty executable search path and no desktop. Check the required startup frame, window authority, state responses and EOF shutdown.
- Keep regression tests beside the Rust implementation. The [archived JavaScript comparison suite](https://github.com/TerminallyLazy/a0-launcher/tree/archive/javascript-reference/tests/reference) is available with its original lockfile in a separate checkout. Use synthetic profiles and endpoints there. Do not import the archived service into the active source, tests or bundles.
- `native/` exercises the real Rune tree through the test module in `src/main.rs`. Check pointer actions, accessible labels, editor privacy, compact layout, A0 Tag, tab mounting, name-toggle placement at compact and wide sizes and drag gestures with synthetic data. `shell/instance_observer.js` is the production observer for web pages and gets its own browser-event checks.

## Verification

Run `cargo test --locked` for native behavior. Run `npm test` for packaging and `npm run test:smoke` for the window and browser checks.

## Child DOX Index

There are no child scopes.
