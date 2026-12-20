# Capability and Integration Matrix

This file records what Agent OS can do today, what needs owner setup, and what
is intentionally not connected. Nothing here claims a live connection unless
the owner has added the account or credential.

## Built-in runtime capabilities

| Capability | Status | How it works | Limits |
| --- | --- | --- | --- |
| Agent orchestration | Implemented | Main agent delegates `task.delegate` child tasks, waits for results, and synthesizes. Specialist templates cover research, engineering, business, personal, creative, social, and Agent OS maintenance roles. | Concurrent runs are limited by the worker loop and model provider queue. |
| Specialist catalog | Implemented | 60+ built-in templates in `agents.rs`. Agents are created on demand from templates; they do not run permanently. | New agents created by an agent need owner approval and cannot exceed the caller's tools. |
| Model routing | Implemented | Fixed or automatic policy; automatic routing honors allowed providers, locality, preferred models, and catalog order. | Task-complexity scoring is deterministic and simple; no learned routing yet. |
| Model fallback | Implemented | Automatic policies try the ordered model candidates when a provider connection, HTTP, or response error occurs. Fixed policies stay fixed. | Fallback happens inside one model step; a failed step may retry from the worker queue. |
| Parallel model calls | Implemented | Requests are serialized per provider base URL and run in parallel across different providers. | One local llama.cpp server still handles one request at a time. |
| Context compression | Implemented | Managed billion-context (`bili`) proxy runs on loopback when installed, routes model calls through `/bili/`, and replaces built-in compaction with model-driven compression. Local compaction stays as fallback. | Requires Node.js and `npm install -g billion-context --prefix=~/.local`; default context limit is 100000 tokens unless a model declares a window or `AGENT_OS_CONTEXT_LIMIT` is set. |
| Web research | Implemented | `web.search` returns Bing titles, URLs, and snippets. `http.fetch` reads public text pages. The live browser handles pages that need JavaScript or clicks. | Bing may rate-limit or show different markup. `web.search` results are marked untrusted. |
| Browser operator | Implemented | Persistent per-agent Chromium profile, click/type/press/scroll/screenshot/video, live owner view with click, drag, and type, CAPTCHA handover, and 24-hour open sessions. | Single validated host plus CAPTCHA domains resolve; other third-party hosts are blocked. CAPTCHAs are solved by the owner, not bypassed. |
| MCP tools | Implemented | Owner adds streamable HTTP MCP servers; discovered tools enter the normal policy and approval gateway. | No stdio MCP transport. Servers need a reachable URL and token if required. |
| Workspace and shell | Implemented | Scoped file tools plus allowlisted argv shell inside `unshare -Urn` with timeouts. | No full container sandbox; no arbitrary command list; command tools need approval. |
| Jobs and workflows | Implemented | Durable manual, schedule, webhook, and event jobs; agent jobs; DAG workflow jobs with dependencies, conditions, delays, and retries. | Single server process; no Temporal-style multi-worker history. |
| Memory | Implemented | Scoped memories with confidence, sensitivity, verification, and SQLite FTS5 search. | No semantic/vector search. |
| Skills | Implemented | Versioned instructions with schemas, required tools, tests, and quarantine until owner validation. | Skill drafting is assisted by an agent; validation is deterministic. |
| Approvals and policy | Implemented | Eight-axis risk scoring, permission intersection, action-bound single-use approvals, hard denies, audit chain. | Risk weights are owner settings, not adaptive. |
| Observability | Implemented | Activity timeline, audit chain, model usage, run inspector, task and job history, notifications, Web Push. | No OpenTelemetry/Langfuse export yet. |
| Capability gap analysis | Implemented | `capability.gaps` reports failed-run causes, provider/credential gaps, disabled tools, quarantined skills, and MCP errors. The proactive scan suggests fixes for repeated failed runs. | Suggestions are advisory; fixes remain owner-gated. |

## Social and community platforms

No social publishing or messaging connector is connected by default. The
following assessment is based on platform API rules; verify current terms and
pricing before connecting.

| Platform | Public research | Monitoring | Publishing API | Messaging API | Auth needed | Notes |
| --- | --- | --- | --- | --- | --- | --- |
| X | Browser/search | Yes with API or browser | Paid API tiers | Limited | OAuth 2.0 / API key | API pricing and posting limits change often. |
| Instagram | Partial via browser | Limited | Meta Graph API for business accounts | DM API limited | Meta OAuth | Personal accounts have very limited API access. |
| Facebook | Partial via browser | Limited | Pages via Graph API | Messenger API | Meta OAuth + app review | Page messaging needs approved permissions. |
| Threads | Partial via browser | Limited | Threads API | No general DM API | Meta OAuth | API coverage is still growing. |
| TikTok | Partial via browser | Limited | Content Posting API | No open DM API | OAuth + app approval | Publishing needs audited app access. |
| LinkedIn | Partial via browser | Limited | Organization pages via API | Messaging API restricted | OAuth + partner access | Personal posting API is restricted. |
| YouTube | Search/fetch | Limited | Data API upload | Comments via API | Google OAuth | Upload quota is limited. |
| Pinterest | Partial via browser | Limited | Pinterest API | No general DM API | OAuth | Needs app review. |
| Snapchat | Limited | Limited | Ads/Public Profile APIs | No general DM API | Snap OAuth | Consumer automation is restricted. |
| Reddit | Search/fetch | Yes with API | API posting | Chat API limited | OAuth | Free API tier needs an app and user agent; strict rate limits. |
| Bluesky | Public AT Protocol search | Yes via API | AT Protocol | Chat/API | App password or OAuth | Open protocol; easiest to self-host and monitor. |
| Mastodon | Public search and RSS | Yes via API | Mastodon API | Direct statuses/DMs | OAuth per instance | Instance rules differ. |
| GitHub | Search/fetch | Yes | REST/GraphQL | Issues/comments | Token or GitHub App | Good first connector for a developer workflow. |
| Hacker News | Search/fetch | Yes | No official write API | No | None | Read-only; Algolia API or page fetch. |
| Stack Overflow | Search/fetch | Yes | No normal posting API | No | None | Use public search pages with care. |
| Dev.to | Search/fetch | Yes | Forem API | No general DM | API key | Easy publishing connector for owners who want it. |
| Hashnode | Search/fetch | Limited | GraphQL API | No | Token | Publishing token needed. |
| Product Hunt | Search/fetch | Limited | GraphQL API | No | Token | Rate limited. |
| Indie Hackers | Browser only | Limited | None | No | None | No public write API. |
| Lobsters | Search/fetch | RSS | No public write API | No | None | Small community; respect rules. |
| Discord | Browser only | Yes with bot | Bot API | Bot API | Bot token | Bot must be invited by an admin. |
| Telegram | Partial | Yes with bot | Bot API | Bot API | Bot token | Bots cannot read arbitrary groups unless added. |
| WhatsApp | No | No | Cloud API | Cloud API | Meta business verification | Business account and approval required. |
| Signal | No | No | No official bot API | No | None | Do not automate a personal account. |
| Slack | Search with token | Yes | Slack API | Slack API | Bot OAuth token | Workspace admin must approve the app. |
| Microsoft Teams | Limited | Limited | Bot/Graph API | Bot/Graph API | Microsoft OAuth | Tenant admin consent needed. |
| Matrix | Yes via client API | Yes via sync | Client API | Client API | Access token | Self-host friendly. |
| IRC | Yes via IRC | Yes | IRC messages | IRC | Server password/nick | Plain IRC has no rich API. |
| Lemmy | Search/fetch | Yes via API | Lemmy API | Private messages API | Token | Instance rules differ. |
| Twitch | Search/fetch | Yes via Helix | Helix API limited | Chat via IRC/Helix | OAuth | Chat and event subscriptions need scopes. |
| WeChat / Weibo / Xiaohongshu / Douyin / Bilibili / Kuaishou | Browser only | Limited | Official developer programs only | Restricted | Chinese business verification | Most APIs need a registered business and local approval. |
| LINE / KakaoTalk / VK | Browser only | Limited | Official bot APIs | Official bot APIs | Provider tokens | Region and business verification apply. |

## Integration options evaluated

| Tool | Purpose | Status | Cost / license | Notes |
| --- | --- | --- | --- | --- |
| Built-in MCP client | Connect MCP servers | Implemented | Free, project code | Best default for new tools; tools stay behind policy and approvals. |
| SearXNG | Self-hosted web search | Not installed | Free, open source | Recommended if you want a search API without a commercial key. `web.search` works without it today. |
| Firecrawl / Crawl4AI | Crawl and extract sites | Not installed | Free self-host options; paid cloud | Useful later for large crawls. `http.fetch` and the browser cover small cases now. |
| Playwright / Browser Use / Stagehand / Browserbase | Browser automation | Not added | Mixed; Browserbase is paid | The existing Rust CDP browser already covers the current need, so it was not replaced. |
| Postiz / Ayrshare / PostEverywhere | Social scheduling and publishing | Not connected | Paid or self-host | Requires owner accounts and approval flow. Add after a platform connector is chosen. |
| Xpoz / FeedMCP / FetchLayer | Social listening | Not connected | Paid/varies | Requires accounts and API keys. |
| Temporal | Durable workflow engine | Not installed | Free open source / paid cloud | The built-in SQLite engine meets single-owner needs; adopt only for multi-worker scale. |
| n8n / Activepieces | Integration automations | Not installed | Free self-host / paid tiers | Useful for OAuth-heavy connectors later. |
| OpenTelemetry / Langfuse / Promptfoo | Observability and evals | Not installed | Free self-host options | Built-in activity, audit, and usage logs exist; export is a future step. |
| Whisper / Piper / Kokoro / FFmpeg | Audio transcription and speech | Only FFmpeg is used for browser video | Free, open source | Media agents currently produce plans and scripts, not rendered audio. |
| PostgreSQL + pgvector / Qdrant | Semantic memory | Not installed | Free, open source | SQLite FTS5 is the current memory search. |

## Known gaps

- OpenAPI import is not implemented. MCP is the supported path for new external
  tools. OpenAPI and OAuth connector wizards are future work.
- Memory search is full-text only (SQLite FTS5). Semantic embeddings and a
  vector store are not installed.
- Social, email, and calendar integrations have no live connector yet. The
  specialists can research and draft, but sending or publishing needs a
  connected account and owner approval.
- Media generation and transcription tools are not installed. Creative agents
  produce plans, scripts, and text artifacts.
- Observability stays inside Agent OS (activity, audit, usage). No OpenTelemetry,
  Langfuse, or prompt evaluation export exists yet.
- The durable job engine is single-process SQLite. Multi-worker scale would need
  a shared database and a distributed queue.

## Manual owner setup checklist

- Add at least one model provider credential or local model URL in Models & providers.
- Refresh the model catalog and test the connection.
- Subscribe this device to Web Push in Inbox if you want CAPTCHA and approval alerts when the app is closed.
- Add MCP servers on the Tools page for external capabilities that already speak MCP.
- Connect social, email, or calendar accounts only after deciding which official
  integration you want. No account tokens are stored until you add them.
- Optional: add a second model provider so automatic fallback has a real spare.
