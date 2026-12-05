# Contributing to yfyt

Contributions, bug reports, and feature ideas are welcome!

## Development Setup

1. Install the latest stable Rust toolchain (`1.88+`, Edition 2024) along with `rustfmt` and `clippy`.
2. Ensure `yt-dlp` and `mpv` are available in your `PATH` for manual testing.
3. Clone and test locally:
   ```bash
   git clone https://github.com/ferdymf/yfyt.git
   cd yfyt
   cargo test
   ```

## Before Opening a Pull Request

Please make sure all checks pass cleanly:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
```

If your change touches YouTube search, format parsing, or download handling, also run the live integration tests:

```bash
cargo test -- --ignored --nocapture
```

## Guidelines

- Keep the UI minimalist, keyboard-first, and transparent-background friendly (`Color::Reset`).
- Avoid blocking the TUI render/event thread — offload network I/O, image decoding, and subprocess work to Tokio tasks.
- Add unit or `TestBackend` UI tests for bug fixes and new behaviors whenever practical.
