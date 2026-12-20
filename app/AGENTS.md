# Launcher artwork and setup guide

## Ownership

- `assets/a0-fullDark.svg` is the original two-line Launcher wordmark. Rune loads it from compiled bytes. Retain the 236 × 59 viewBox and the original lettering.
- `assets/darkSymbol.svg` supplies the built-in Agent Zero symbol for Instance emblems.
- `assets/setup-showcase/slides.json` and its six PNGs are the entire updateable walkthrough. The executable draws every control and supplies the actual operation and progress state.

## Contracts

Each slide contains a unique alphanumeric or hyphenated ID, plain title, description, image description and an approved PNG basename. Keep text within the limits in `src/showcase.rs`. Coordinate schema changes with `packaging/scripts/showcase.js`, `src/service/releases/content.rs` and the worker’s resource checks. Preserve all six images and the manifest in offline builds. Keep URLs, HTML, scripts, browser dependencies, generated files and secrets out of the bundle.

## Verification

Run `npm test`, `cargo test --locked` and `npm run test:smoke`. Check the first slide and the original wordmark in an actual packaged window.

## Child DOX Index

There are no child scopes.
