# Install

Prebuilt binaries for macOS and Linux (arm64 and x86_64) install to `~/.local/bin`:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/zdhrc/bts/releases/latest/download/bts-installer.sh | sh
```

Verify with `bts --version`. Later, `bts update` fetches and installs the latest release in place. To build from source, run `cargo install --path crates/cli` from the repository root. Installer-managed updates are not available for source builds.

Next: [Teach your coding agent the language](03-teach-your-agent.md)
