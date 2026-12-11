<div align="center">

# cursor-byok · Fixes & Enhancements

A local model gateway for Cursor: use your own model APIs while keeping Agent workflows.

Forked from [leookun/cursor-byok](https://github.com/leookun/cursor-byok), with fixes and enhancements maintained in [Roshin0320/cursor-byok](https://github.com/Roshin0320/cursor-byok).

[中文说明](./README-CN.md) · [Fork Releases](https://github.com/Roshin0320/cursor-byok/releases) · [Report an Issue](https://github.com/Roshin0320/cursor-byok/issues) · [Upstream User Guide](https://docs.leokun.cn)

[![CI](https://github.com/Roshin0320/cursor-byok/actions/workflows/ci.yml/badge.svg)](https://github.com/Roshin0320/cursor-byok/actions/workflows/ci.yml)
[![License](https://img.shields.io/github/license/Roshin0320/cursor-byok?style=flat-square)](./LICENSE)
[![Platforms](https://img.shields.io/badge/platform-macOS%20%7C%20Windows%20%7C%20Linux-lightgrey?style=flat-square)](https://github.com/Roshin0320/cursor-byok/releases)

</div>

![Connect cursor-byok to a wide range of model APIs](./images/en-brand-1.png)

![cursor-byok dashboard](./images/en-home-1.png)

## About

cursor-byok runs a service on your machine that connects Cursor to the model APIs you configure, adapting protocols and coordinating tool calls, Skills, MCP, and multi-turn conversations.

This repository is a fork, not the upstream release channel. The original project and its contributors provide the foundation; the differences below identify integrated upstream work separately from this fork's extensions.

> [!IMPORTANT]
> cursor-byok is free and open source, but connected model providers may charge for usage. This project is independent of, and not endorsed by, Cursor or its developers.

## Fixes, Additions, and Optimizations in This Fork

Independent versions of this fork start at **`1.1.0`**. These changes describe the current `main` source, not a claim that `v1.1.0` is already published. Older installers may not include them; features on other development branches are not included here.

### Fixes

- **Newer Cursor Agent execution paths:** Adjust the Agent loop flag in bootstrap responses so that BYOK retains the server-owned Agent loop rather than receiving requests through an incompatible local inference path.
- **Binary BidiAppend payloads:** Decode Cursor's `data_binary` payloads as well as hex-encoded `data`. When binary data is present, validate and parse it first instead of treating the request as empty.
- **Native-model image history:** Decode hex-serialized `Uint8Array` images in Cursor CoreMessage history rather than requiring every image to be a Base64 string. Preserve image bytes, MIME types, and history references when continuing through BYOK. Structured native tool results are retained as JSON text rather than replaced with empty strings, with a further-restart regression test.
- **Codex account deduplication:** Plugin `0.1.8` keys resources by both account/workspace and user identity, so different users sharing an `account_id` no longer overwrite one another. Token rotation for the same user/workspace still updates one record. Existing keys and overwritten credentials are not automatically migrated or restored: retain original credentials, back up and rebuild the Codex account list before importing; importing directly into the old list can create duplicates.
- **Plugin state races:** Serialize resource writes and apply background refresh results only when the resource snapshot still matches, preventing slow refreshes from overwriting newer credentials.
- **Resource errors and rate-limit messages:** Avoid pointless retries for non-retryable resource errors. Distinguish Claude inference throttling from exhausted subscription quota and include a validated upstream request ID when available.

### Additions and Integrations

- **Claude OAuth connection:** Integrate [upstream PR #492](https://github.com/leookun/cursor-byok/pull/492), including browser authorization, account identity, model discovery, and streaming Messages inference. The OAuth foundation is integrated upstream work, not wholly original to this fork.
- **Claude subscription usage:** Show remaining 5-hour, weekly all-model, and model-specific quota percentages in plugin account management, plus monthly extra-usage spending, its cap, and prepaid usage-credit balance when returned by the provider.
- **Quota-aware selection and automatic account failover:** Prefer the ready account with the earliest future weekly all-model quota reset. If a plugin reports an account resource error, persist its cooldown/invalid state and rotated credentials first, then try another eligible account within the same invocation if no model event has been emitted. Each account is tried at most once; exhaustion returns an explicit error without requiring a new conversation.
- **Independent background refresh:** Refresh eligible plugin resources immediately at service startup and every 60 seconds thereafter, regardless of whether the overview page is open. Account management also offers manual refresh.
- **OAuth inference compatibility:** Following [upstream PR #493](https://github.com/leookun/cursor-byok/pull/493), prepend the fixed system block while keeping original instructions in a separate, unchanged block.

### Optimizations

- **Checkpoint history queries:** Constrain SQLite join order to avoid scanning all checkpoint/message associations while preserving message order. Query-plan and ordering regression tests cover this change; no unmeasured speedup is claimed.
- **Credential and usage refresh:** Rotate tokens only when near expiry or after a usage-endpoint 401. Preserve existing usage on lookup failure and retain credentials that have already been rotated.
- **Failover recording:** Keep each account attempt's request, response, usage, and timing separate. A rejected attempt can remain visible as a 429 record without becoming the invocation's final error after successful failover.
- **Regression coverage:** Add tests for binary/hex payloads, HTTP/gzip transport, resource selection, plugin refresh, and competing state updates.

> [!NOTE]
> Failover is limited to plugin-reported account resource errors before any model event. It never replays a partially emitted response/tool call, a cancelled invocation, or a request-parameter error. Only accounts eligible at invocation start and not yet tried can be selected; the call does not wait out cooldowns or route by model-specific quota. Failed accounts retain their cooldown/invalid state, and an unavailable pool returns an error. Usage may be stale and remaining quota does not guarantee inference access. Respect provider limits and terms.

Representative commits: `162e91c` (Agent compatibility and history queries), `0501a45` (PR #492 integration), `7a9d50d` (OAuth and plugin-state extensions), `7e1d11a` (usage and account selection), and `35b06e6` (binary BidiAppend). See the [Claude OAuth plugin documentation](./server/plugins/build-in/claude-auth/README.md) for implementation details and limitations.

## Core Features Inherited from Upstream

- **Custom model channels:** Configure endpoints, credentials, model IDs, headers, and generation parameters.
- **Three API protocols:** OpenAI Responses, OpenAI Chat Completions, and Anthropic Messages compatible services.
- **Model management:** Add, duplicate, edit, reorder, and batch-test configurations.
- **Connection benchmarks:** Inspect time to first token, generation speed, total duration, and raw provider responses.
- **Agent workflows:** Tool calling, Skills, MCP, and multi-turn conversations.
- **Session metrics:** Token usage, cache hit rate, conversation turns, and estimated value.
- **TAB completion:** Public, official direct, and self-hosted service options.
- **Cross-platform desktop app:** macOS, Windows, and Linux.

## Quick Start

1. Open this [fork's Releases page](https://github.com/Roshin0320/cursor-byok/releases) and check that the release notes include the fixes you need. If no suitable build is published, [build from source](#local-development). Upstream installers do not include fork-only changes.
2. Launch cursor-byok, open **Cursor Configuration**, and follow the prompts to initialize the local CA.
3. Add your model endpoint, API key, and model ID in model settings, save, and run the connection test.
4. Keep cursor-byok running after the test passes.
5. After upgrading Cursor or completing initial model configuration, quit Cursor completely, restart it, and open a **new conversation**. Select your configured model explicitly, not **Auto**.

Use the [upstream guide](https://docs.leokun.cn) for general setup. This README and this repository's release notes describe fork-specific differences.

> [!WARNING]
> In-app update URLs and the updater verification key currently still use upstream configuration. **Update checks do not point to this fork.** Before independent releases, configure the fork's update endpoints and signing key as described under [CI and Releases](#ci-and-releases). Until then, obtain fork builds manually from this repository's Releases page.

### Continue Existing Conversations After a BYOK Restart

Current checkpoints store history using 32-byte Blob IDs and should survive a service restart without requiring a new conversation. This branch also includes an explicitly authorized, one-time inline-history importer: when sending a new user message, it validates historical JSON and completed tool rounds, converts messages to the current format, and waits for Cursor to acknowledge the Blobs before continuing. Successfully published checkpoints contain current-format references only.

Historical text, `reasoning_content`, and `reasoning_signature` replay envelopes are preserved in the current checkpoint format. Completed historical tools are not re-executed, and unsupported content is not silently discarded. Mixed inline/reference histories, missing tool results, unknown fields, and pending tools are rejected with an explicit error. This importer does not resume unfinished old-format tools; the existing current-format tool-resume path remains unchanged.

To try a build containing this fix, save your files, fully quit the old BYOK process, start the new build, and send a short message in the **existing conversation**. Do not clear the database, reset certificates, or reauthorize accounts. Simulated restart tests are not a guarantee that every real historical conversation can be imported.

## Model Configuration

![cursor-byok model settings](./images/en-model-1.png)

| Model family | Provider type | Request protocol |
| --- | --- | --- |
| Claude | Anthropic | Messages API |
| GPT / OpenAI | OpenAI | Responses API |
| Other compatible models | OpenAI | Chat Completions API |

For GPT models, prefer Responses API; Chat Completions may not preserve prompt caching. Configure the upstream model ID separately from its display name. Set context/output limits, reasoning effort, custom headers, and additional JSON parameters only as supported by your provider, then test the connection.

For Claude subscription access, open plugin management, initialize the plugin runtime if prompted, select **Claude OAuth**, sign in through the local browser, sync models, and enable a returned model. The browser must run on the same machine as the server. No credential-file import or automatic API-key fallback is provided.

Official Cursor and local models can coexist when the official account has entitlement. **Auto uses official models only**, not your local model configurations.

## Data Flow

```text
Cursor --Agent requests / tool results--> Local service (protocol adapter -> Agent loop)
  ^                                           |
  |                                           +--API channel----> Your model API
  +----streaming output / next tool request----+
                                              +--plugin channel-> Select ready account -> Model API

Local service <--read/write--> Local SQLite / private plugin storage
                               (conversations, settings, credentials, resource state)
Service startup -> Background refresh loop (immediate, then every 60 seconds)
                   -> Usage lookup / credential refresh as needed
                   -> Account state for subsequent request selection
```

Background refresh does not create a new Cursor conversation. An account is selected at request start; refresh results affect subsequent selection. Local credential storage is **not a promise of OS-keychain encryption**. Model, OAuth, and usage requests still reach the relevant provider; follow its privacy and billing policies.

## Project Structure

```text
cursor-byok/                          # Desktop app and local gateway
├── apps/desktop/                     # Desktop product entry point
│   ├── src/                         # UI, model/plugin management, and settings
│   └── src-tauri/                   # Desktop lifecycle, packaging, and updates
├── server/                          # Local gateway service
│   ├── src/                         # Rust service implementation
│   │   ├── cursor/                  # Cursor protocols, conversations, and tools
│   │   ├── run/                     # Agent execution loop and tool rounds
│   │   ├── provider/                # Provider requests and streaming responses
│   │   ├── plugin/                  # Plugin runtime, state, and account selection
│   │   ├── model/                   # Conversation, model, and run data definitions
│   │   ├── store/                   # SQLite persistence
│   │   ├── control/                 # Desktop management API
│   │   ├── local_app/               # Cursor accounts, CA, processes, and proxy
│   │   └── search/                  # Web and Semble search integration
│   ├── plugins/build-in/            # Bundled authentication plugins
│   │   └── claude-auth/             # Claude OAuth, credential refresh, and usage
│   ├── prompt/                      # Cursor mode-specific prompts
│   └── migrations/                  # Database schema changes
├── crates/semble-core/              # Local code indexing and search
├── protocols/cursor/                # Cursor protocol definitions
├── support/                         # Protocol tooling and benchmarks
├── .github/workflows/               # GitHub automation
│   ├── ci.yml                       # Push/PR code checks
│   └── release.yml                  # Tag-triggered cross-platform releases
├── Cargo.toml                       # Rust workspace configuration
└── Makefile                         # Development, checking, and build commands
```

## Local Development

Install Rust/Cargo, Node.js 22/npm, and Tauri 2 system prerequisites. Plugin checks additionally require Deno 2.9.6; Docker is needed only for container builds. Linux system dependencies are listed in the [CI workflow](./.github/workflows/ci.yml).

```bash
npm --prefix apps/desktop ci

make dev-web        # Start the frontend development server
make dev-desktop    # Start the desktop application

make check          # Rust checks/tests and frontend checks/build
make build-web      # Build frontend assets
make build-server   # Build the local Rust service
make build-desktop  # Build desktop installers with a local signing key
make build-docker   # Build a Docker image
```

Run the plugin checks separately; `make check` does not include them:

```bash
cd server/plugins/build-in/claude-auth
deno task check
deno task lint
deno task fmt
deno task test
deno task test:host
```

## CI and Releases

**Ordinary pushes do not generate desktop installers.** Code checks and publication have separate triggers:

| Action | Workflow | Result |
| --- | --- | --- |
| Push to `main`, or open/update a PR | [CI](./.github/workflows/ci.yml) | Rust formatting, Clippy and tests; Deno plugin checks/tests; frontend types and production build; Windows/macOS desktop Clippy. No desktop installer uploads. |
| Push a `v*` tag | [Release desktop app](./.github/workflows/release.yml) | Validate release requirements, then build and publish Linux x86_64, Windows x86_64, and macOS ARM64/x86_64 installers and update manifests. |
| Push only another branch, create a tag only locally, or push an unchanged existing tag | No new release trigger | No new desktop Release. |

### Fork Setup Checklist

1. **Enable Actions.** Check this fork's **Actions** tab and repository policies. Fork workflows may initially be disabled. If a normal `main` push produces no CI run at all, check this first.
2. **Configure your own updater signing key.** Forks do not inherit upstream Actions Secrets. The release workflow requires `TAURI_SIGNING_PRIVATE_KEY`, plus `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` if the key is password-protected. Generate your own key; keep the private key in secure storage and the Actions Secret, never in git.
3. **Change updater endpoints and the public key.** Update `plugins.updater.pubkey` and `endpoints` in the [Tauri configuration](./apps/desktop/src-tauri/tauri.conf.json), and the [Windows portable update URL](./apps/desktop/src-tauri/src/update/mod.rs). Changing README download links alone does not configure independent updates.
4. **Choose a new, consistent version.** The tag must equal `v<desktop version>`. Synchronize [package.json](./apps/desktop/package.json), [tauri.conf.json](./apps/desktop/src-tauri/tauri.conf.json), and the [desktop Cargo.toml](./apps/desktop/src-tauri/Cargo.toml), including the [npm lockfile](./apps/desktop/package-lock.json) and [Cargo.lock](./Cargo.lock). Never overwrite existing tags or published versions.
5. **Have the repository owner trigger the release.** The workflow requires the tag pusher to match the repository owner and the tagged commit to be contained in remote `main`. Only a new matching `v*` tag push triggers publication; no manual dispatch is configured.

The workflow stages a draft and publishes it as Latest only after every platform build and update-manifest step succeeds. Existing tags do not move when `main` changes, and older or upstream installers do not acquire new source fixes automatically.

This section documents checked-in workflow behavior, not verified GitHub-side Actions settings, Secrets, or run status. Inspect this [fork's Actions runs](https://github.com/Roshin0320/cursor-byok/actions) for actual failures.

## Direction, Support, and Attribution

This fork focuses on Cursor compatibility, Claude OAuth usage/account selection, and local runtime stability. The [upstream roadmap](https://github.com/leookun/cursor-byok/discussions/32) describes upstream plans, not a commitment by this fork.

- Fork-specific bugs and enhancements: [this repository's Issues](https://github.com/Roshin0320/cursor-byok/issues).
- General setup: [upstream user guide](https://docs.leokun.cn).
- Original project and contributors: [leookun/cursor-byok](https://github.com/leookun/cursor-byok).
- Upstream community: [Telegram](https://t.me/cursor_byok); QQ groups `1095916242`, `1094411438`, `1095918002`, `1094419321`.

When reporting a problem, include OS, app version/commit, provider type, request protocol, sanitized endpoint, error, and reproduction steps. Never publish API keys, OAuth tokens, or other credentials. Contributions are welcome; run `make check` and the relevant plugin checks before submitting changes.

## License

[MIT License](./LICENSE). Thanks to the upstream author and contributors for the original project.
