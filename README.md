<div align="center">

<img src="assets/logo.png" alt="MultiClaude" width="160">

# MultiClaude

### Claude Desktop, Claude Code and Claude Science with any models, side by side

[![Version](https://img.shields.io/github/v/release/iaa2005/multi-claude?color=D97757&label=version)](https://github.com/iaa2005/multi-claude/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/iaa2005/multi-claude/total?color=D97757)](https://github.com/iaa2005/multi-claude/releases)
[![License](https://img.shields.io/badge/license-MIT-lightgrey.svg)](LICENSE)

**[Download](https://github.com/iaa2005/multi-claude/releases/latest)** · [What it adds](#what-it-adds) · [Quick start](#quick-start) · [Context windows](#context-windows) · [Building](#building)

</div>

MultiClaude is a desktop app that connects Claude clients to several model providers at once: DeepSeek, Xiaomi MiMo, OpenRouter, a local model, the Anthropic API. A local gateway shows all their models in one list and sends each request to the provider of the model you picked.

It is a fork of [CC Switch](https://github.com/farion1231/cc-switch) 4.0.11 by Jason Young and keeps its features for Codex, Gemini CLI, Grok Build, OpenCode and other tools. MultiClaude is an independent project, not affiliated with CC Switch or Anthropic.

## What it adds

- **Claude Desktop aggregation.** Models from several providers appear in Desktop's own model picker, each listed once with the provider underneath. Adding or removing a provider needs no Desktop restart.
- **Claude Science.** Use your claude.ai subscription and third-party or local models at the same time, in one model list. Claude models run on your subscription; the others are billed to their providers' keys. See [the notes](docs/claude-science.md).
- **Any context window.** Give each model its real window, such as `256K`, `1M` or `4M`, instead of a single 1M switch.
- **Fixes for third-party providers in Claude Code**, such as the `422 ... unknown variant tool_definition` error when MCP servers connect mid-session.
- **Its own data and updates.** Settings live in `~/.multiclaude`, so MultiClaude can run next to CC Switch, and updates come from this repository. **Settings → Data** imports your providers, usage and MCP servers from CC Switch.
- **Russian interface**, along with English, Chinese, Japanese and Turkish.

## Install

Windows 10 or later, x64. Download from [Releases](https://github.com/iaa2005/multi-claude/releases/latest):

- `MultiClaude_<version>_x64-setup.exe`: installer, updates itself
- `MultiClaude.exe`: portable, needs WebView2 (normally already present on Windows 10 and 11)

There are no macOS or Linux builds.

## Quick start

1. Pick a client in the sidebar and click **+** to add a provider from a preset or your own endpoint.
2. Choose how the client connects:

   | Mode | What happens |
   | --- | --- |
   | **Direct** | The client talks to one provider without the gateway. |
   | **Routing** | Requests go through the local gateway, which maps models and converts API formats. |
   | **Aggregation** | Models from every provider you add share one list. |

3. In **Aggregation**, click **Add** on each provider you want, then choose a model in the client.

In Claude Science, Direct works only with the official account: Science signs every request with your claude.ai sign-in. Third-party models need Routing or Aggregation.

## Context windows

Set a model's window in its provider's form: `200K`, `1M`, `4M`, or an exact token count such as `262144`. What a larger window changes depends on the client:

| Client | Windows above 1M |
| --- | --- |
| Claude Code, Direct | Used as entered. |
| Claude Code, Aggregation | Claude Code has one window setting for all models, so it gets the smallest window in the list. To use 4M, aggregate only models above 1M. |
| Claude Code, Routing | Limited to 1M: Claude Code sees `claude-*` names and applies its own limit. |
| Claude Desktop | Counted as 1M: Desktop only distinguishes whether a model reaches 1M. |

The gateway also reports the exact number as `max_input_tokens` in `/v1/models`.

## Building

You need Node.js, pnpm, Rust and the Visual Studio C++ build tools.

```powershell
pnpm install
pnpm dev                 # run the app in development
pnpm typecheck
pnpm test:unit
cargo test --lib --manifest-path src-tauri/Cargo.toml
scripts\build.cmd        # installer and portable exe
```

`scripts\build.cmd` signs the installer for the updater when `%USERPROFILE%\.tauri\multiclaude-updater.key` exists. Keep that key out of the repository.

Built with Tauri 2, Rust, React 18, TypeScript and SQLite.

## Documentation

The guides in [docs](docs/user-manual/en/README.md) come from CC Switch and describe the shared features under its name.

## License

[MIT](LICENSE). Original work © Jason Young and the CC Switch contributors.
