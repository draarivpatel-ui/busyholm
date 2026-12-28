# Contributing to Busyholm

Thanks for your interest. Busyholm is a desktop companion that grows from the activity of your AI coding agents. See [README.md](README.md) for what it does, the repository layout and detailed build instructions.

## What you need

Node.js 22.18 or newer, npm, and Rust 1.92 or newer (from [rustup.rs](https://rustup.rs)). The app shell uses Tauri v2; platform-specific build tools are listed in [app/README.md](app/README.md).

## Build

```sh
npm ci
npm ci --prefix world/art
npm ci --prefix app
node app/scripts/assemble-frontend.mjs --build-real
```

See [README.md](README.md) for what each step does and for the commands to run the app.

## Test

```sh
npm test
```

This runs the TypeScript contract tests and the privacy canary self-tests. On a clean GitHub Linux runner it takes about 2 seconds; on Windows about 5 seconds.

The Rust crates have their own suites:

```sh
cargo test --workspace --locked
```

See [README.md](README.md) for the full list of test commands, including the renderer, progression engine and verification harness.

## Picking an issue

Look for the [good first issue](https://github.com/draarivpatel-ui/busyholm/labels/good%20first%20issue) or [help wanted](https://github.com/draarivpatel-ui/busyholm/labels/help%20wanted) label. Ask in the issue that you take it, and it is then kept for you.

## Changes and tests

Every change needs a test that fails without it. Add the test in the same pull request as the change. Run the whole suite before opening a pull request.

## AI help

AI tools are fine when said openly in the pull request.

## License

By contributing you agree that your contribution is licensed under the MIT License in [LICENSE](LICENSE).
